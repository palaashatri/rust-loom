//! Audio-driven keyframe generation from a WAV file.
//!
//! The composition model has no audio-asset track, so the contained wiring
//! for the core engine's `generate_audio_driven_keyframes` is an explicit
//! generation command: the user picks an uncompressed 16-bit PCM WAV file,
//! its envelope is extracted at the composition frame rate, and the result
//! is applied as `scale` keyframes on the active layer. The edit goes
//! through the normal undo checkpoint, so it is fully reversible.

use loom_desktop::OpenFileRequest;
use loom_motion_core::{generate_audio_driven_keyframes, CompositionDocument};

use crate::{initial_directory, refresh_motion, report_recovery, set_status, GuiState, MotionApp};

/// Import budgets for the WAV path: a picked file is untrusted input, so
/// its byte size, decoded sample count, and generated envelope size are
/// capped before allocation (mirrors the repo import-cap rule).
const MAX_WAV_BYTES: usize = 64 * 1024 * 1024;
const MAX_DECODED_SAMPLES: usize = 16_777_216;
const MAX_ENVELOPE_KEYFRAMES: usize = 100_000;

/// Parses an uncompressed 16-bit PCM WAV (RIFF/WAVE) byte stream into mono
/// samples in `[-1, 1]` plus the sample rate. Multi-channel files are
/// downmixed by averaging channels. Compressed, float, and non-16-bit
/// files are rejected with an error naming the unsupported encoding rather
/// than being silently misinterpreted.
pub fn parse_wav_pcm16(bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    if bytes.len() > MAX_WAV_BYTES {
        return Err(format!(
            "WAV file is {} bytes, exceeding the {MAX_WAV_BYTES}-byte limit for audio keyframe generation",
            bytes.len()
        ));
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file (missing RIFF/WAVE header)".to_string());
    }
    let mut format: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size =
            u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let start = offset + 8;
        let end = start.saturating_add(chunk_size);
        if end > bytes.len() {
            return Err(format!(
                "truncated WAV file: chunk '{}' extends past end of file",
                String::from_utf8_lossy(chunk_id)
            ));
        }
        match chunk_id {
            b"fmt " if chunk_size >= 16 => {
                let field16 =
                    |at: usize| u16::from_le_bytes([bytes[start + at], bytes[start + at + 1]]);
                format = Some((
                    field16(0),
                    field16(2),
                    u32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap()),
                    field16(14),
                ));
            }
            b"data" => data = Some(&bytes[start..end]),
            _ => {}
        }
        // Chunks are word-aligned: odd sizes carry one pad byte.
        offset = end + (chunk_size % 2);
    }
    let (audio_format, channels, sample_rate, bits_per_sample) =
        format.ok_or_else(|| "WAV file has no fmt chunk".to_string())?;
    if audio_format != 1 || bits_per_sample != 16 {
        return Err(format!(
            "unsupported WAV encoding (format {audio_format}, {bits_per_sample} bits per sample): only uncompressed 16-bit PCM WAV is supported"
        ));
    }
    if channels == 0 || sample_rate == 0 {
        return Err(format!(
            "invalid WAV fmt chunk: {channels} channels at {sample_rate} Hz"
        ));
    }
    let data = data.ok_or_else(|| "WAV file has no data chunk".to_string())?;
    let frame_bytes = 2 * channels as usize;
    let frames = data.len() / frame_bytes;
    if frames > MAX_DECODED_SAMPLES {
        return Err(format!(
            "WAV file has {frames} samples, exceeding the {MAX_DECODED_SAMPLES}-sample limit for audio keyframe generation"
        ));
    }
    let mut samples = Vec::with_capacity(frames);
    for frame in 0..frames {
        let frame_start = frame * frame_bytes;
        let mut sum = 0.0f32;
        for channel in 0..channels as usize {
            let at = frame_start + channel * 2;
            let value = i16::from_le_bytes([data[at], data[at + 1]]);
            sum += value as f32 / 32_768.0;
        }
        samples.push(sum / channels as f32);
    }
    Ok((samples, sample_rate))
}

/// Applies the audio envelope of `samples` (at `sample_rate`) as `scale`
/// keyframes on the document's active layer, mapped from amplitude
/// `[0, 1]` onto scale `[0.5, 1.5]`. Keyframes outside the active layer's
/// interval are skipped. Returns the number of scale keyframes written.
pub fn apply_audio_driven_keyframes(
    doc: &mut CompositionDocument,
    samples: &[f32],
    sample_rate: u32,
) -> Result<usize, String> {
    if !doc.frame_rate.is_finite() || doc.frame_rate <= 0.0 {
        return Err(format!(
            "composition frame rate must be finite and positive (got {})",
            doc.frame_rate
        ));
    }
    let (start_time, layer_duration) = {
        let layer = doc
            .layers
            .get(doc.active_layer_index)
            .ok_or_else(|| "no active layer to receive audio keyframes".to_string())?;
        (layer.start_time, layer.duration)
    };
    if !start_time.is_finite() || !layer_duration.is_finite() || layer_duration < 0.0 {
        return Err("active layer has an invalid time interval".to_string());
    }
    if sample_rate == 0 {
        return Err("audio produced no keyframes (empty input or zero sample rate)".to_string());
    }
    // Bound the envelope before generating it: only frames up to the layer
    // interval's end can ever be applied, so generate from that prefix of
    // the samples, and reject when even that prefix would exceed the
    // keyframe budget (e.g. a 1 Hz file whose nominal envelope is tens of
    // millions of entries for a layer that accepts hundreds).
    let fps = f64::from(doc.frame_rate);
    let layer_end_seconds = f64::from(start_time) + f64::from(layer_duration);
    let relevant_end = (layer_end_seconds * f64::from(sample_rate)).ceil() as usize;
    let relevant = &samples[..relevant_end.min(samples.len())];
    let estimated_frames = (relevant.len() as f64 * fps / f64::from(sample_rate)) as usize;
    if estimated_frames > MAX_ENVELOPE_KEYFRAMES {
        return Err(format!(
            "audio would produce {estimated_frames} envelope keyframes for the active layer interval, exceeding the {MAX_ENVELOPE_KEYFRAMES}-keyframe limit; trim the audio or lengthen the layer"
        ));
    }
    let envelope = generate_audio_driven_keyframes(relevant, sample_rate, fps, 0.3);
    if envelope.is_empty() {
        return Err("audio produced no keyframes (empty input or zero sample rate)".to_string());
    }
    let layer = doc
        .layers
        .get_mut(doc.active_layer_index)
        .ok_or_else(|| "no active layer to receive audio keyframes".to_string())?;
    let mut applied = 0;
    for keyframe in &envelope {
        let local_time = keyframe.time_seconds as f32 - start_time;
        if local_time >= 0.0 && local_time <= layer_duration {
            layer.add_keyframe("scale", local_time, 0.5 + keyframe.amplitude);
            applied += 1;
        }
    }
    if applied == 0 {
        return Err("audio keyframes fall outside the active layer interval".to_string());
    }
    Ok(applied)
}

fn audio_request(state: &GuiState) -> OpenFileRequest {
    OpenFileRequest {
        title: "Generate Keyframes from Audio (WAV)".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: None,
        filters: vec![state.wav_filter.clone()],
    }
}

/// Runs the "Generate Audio-Driven Keyframes..." action: pick a WAV file,
/// extract its envelope, and apply it to the active layer on a validated
/// clone so a rejected edit never leaves a spurious undo entry.
pub(crate) fn run_generate_audio_keyframes_dialog(app: &MotionApp, state: &GuiState) {
    let path = match state.dialogs.open_file(&audio_request(state)) {
        Ok(Some(path)) => path,
        Ok(None) => {
            set_status(app, "Audio keyframe generation cancelled");
            return;
        }
        Err(error) => {
            set_status(app, format!("Audio file dialog failed: {error}"));
            return;
        }
    };
    if let Ok(metadata) = std::fs::metadata(&path) {
        if metadata.len() > MAX_WAV_BYTES as u64 {
            set_status(
                app,
                format!(
                    "Audio keyframes failed: '{}' is {} bytes, exceeding the {MAX_WAV_BYTES}-byte limit",
                    path.display(),
                    metadata.len()
                ),
            );
            return;
        }
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            set_status(
                app,
                format!("Could not read audio file '{}': {error}", path.display()),
            );
            return;
        }
    };
    let (samples, sample_rate) = match parse_wav_pcm16(&bytes) {
        Ok(parsed) => parsed,
        Err(error) => {
            set_status(app, format!("Audio keyframes failed: {error}"));
            return;
        }
    };
    let mut updated = state.current.borrow().clone();
    match apply_audio_driven_keyframes(&mut updated, &samples, sample_rate) {
        Ok(applied) => {
            // Each generation is a discrete command, not a drag: break
            // coalescing so a second generation snapshots the result of
            // the first and stays independently undoable.
            state.history.borrow_mut().break_coalescing();
            state.checkpoint("audio-keyframes");
            *state.current.borrow_mut() = updated;
            refresh_motion(app, state);
            report_recovery(
                app,
                state,
                format!("Generated {applied} scale keyframes from audio"),
            );
        }
        Err(error) => set_status(app, format!("Audio keyframes failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_motion_core::MotionLayer;

    fn wav_bytes(
        channels: u16,
        sample_rate: u32,
        bits_per_sample: u16,
        interleaved: &[i16],
    ) -> Vec<u8> {
        let data: Vec<u8> = interleaved
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&data);
        bytes
    }

    #[test]
    fn parse_wav_pcm16_decodes_mono_samples() {
        let bytes = wav_bytes(1, 8000, 16, &[0, 16384, -16384, 32767]);
        let (samples, sample_rate) = parse_wav_pcm16(&bytes).expect("parse mono WAV");
        assert_eq!(sample_rate, 8000);
        assert_eq!(samples.len(), 4);
        assert!(samples[0].abs() < 1e-6);
        assert!((samples[1] - 0.5).abs() < 1e-6);
        assert!((samples[2] + 0.5).abs() < 1e-6);
        assert!((samples[3] - 32767.0 / 32768.0).abs() < 1e-6);
    }

    #[test]
    fn parse_wav_pcm16_downmixes_stereo_by_averaging() {
        // One stereo frame: left full-scale/2, right silent -> +0.25 mono.
        let bytes = wav_bytes(2, 44100, 16, &[16384, 0]);
        let (samples, sample_rate) = parse_wav_pcm16(&bytes).expect("parse stereo WAV");
        assert_eq!(sample_rate, 44100);
        assert_eq!(samples.len(), 1);
        assert!((samples[0] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn parse_wav_pcm16_rejects_non_wav_and_unsupported_encodings() {
        let error = parse_wav_pcm16(b"not a wav file at all").expect_err("non-WAV must fail");
        assert!(error.contains("RIFF"), "unexpected error: {error}");

        let eight_bit = wav_bytes(1, 8000, 8, &[1000]);
        let error = parse_wav_pcm16(&eight_bit).expect_err("8-bit WAV must fail");
        assert!(error.contains("16-bit"), "unexpected error: {error}");
    }

    #[test]
    fn apply_audio_driven_keyframes_writes_scale_keys_from_envelope() {
        let mut doc = CompositionDocument::new("audio-test", "Audio Test");
        doc.frame_rate = 10.0;
        let mut layer = MotionLayer::new("layer", "Layer", "VectorShape");
        layer.duration = 1.0;
        doc.add_layer(layer);

        // 1s at 1000 Hz: first half silent, second half loud.
        let mut samples = vec![0.0f32; 500];
        samples.extend(std::iter::repeat_n(0.9f32, 500));
        let applied =
            apply_audio_driven_keyframes(&mut doc, &samples, 1000).expect("apply audio keyframes");

        assert_eq!(applied, 10);
        let scale_keys = &doc.layers[0].scale_keys;
        assert_eq!(scale_keys.len(), 10);
        for key in scale_keys {
            assert!(
                (0.5..=1.5).contains(&key.value),
                "scale key {} outside [0.5, 1.5]",
                key.value
            );
        }
        // The loud half must pulse higher than the silent half.
        let early = doc.layers[0].sample(0.0).scale;
        let late = doc.layers[0].sample(0.95).scale;
        assert!(
            late > early,
            "loud section scale {late} should exceed silent {early}"
        );
    }

    #[test]
    fn apply_audio_driven_keyframes_rejects_missing_layer_and_empty_audio() {
        let mut empty_doc = CompositionDocument::new("no-layer", "No Layer");
        let error = apply_audio_driven_keyframes(&mut empty_doc, &[0.5, 0.5], 1000)
            .expect_err("no active layer must fail");
        assert!(
            error.contains("no active layer"),
            "unexpected error: {error}"
        );

        let mut doc = CompositionDocument::new("empty-audio", "Empty Audio");
        doc.add_layer(MotionLayer::new("layer", "Layer", "VectorShape"));
        let error =
            apply_audio_driven_keyframes(&mut doc, &[], 1000).expect_err("empty audio must fail");
        assert!(error.contains("no keyframes"), "unexpected error: {error}");
        assert!(doc.layers[0].scale_keys.is_empty());
    }

    #[test]
    fn wav_import_budgets_reject_oversized_inputs_before_allocation() {
        let error = parse_wav_pcm16(&vec![0u8; MAX_WAV_BYTES + 1])
            .expect_err("file over the byte budget must fail");
        assert!(error.contains("exceeding"), "unexpected error: {error}");

        // 200k samples at 1 Hz / 60 fps would nominally produce 12M
        // envelope frames for a 2000 s layer: reject by budget, cheaply.
        let mut doc = CompositionDocument::new("budget", "Budget");
        doc.frame_rate = 60.0;
        let mut layer = MotionLayer::new("layer", "Layer", "VectorShape");
        layer.duration = 2000.0;
        doc.add_layer(layer);
        let error = apply_audio_driven_keyframes(&mut doc, &vec![0.5f32; 200_000], 1)
            .expect_err("envelope over the keyframe budget must fail");
        assert!(
            error.contains("envelope keyframes") && error.contains("exceeding"),
            "unexpected error: {error}"
        );
        assert!(doc.layers[0].scale_keys.is_empty());
    }

    #[test]
    fn long_audio_is_bounded_to_the_layer_interval_before_generation() {
        let mut doc = CompositionDocument::new("prefix", "Prefix");
        doc.frame_rate = 10.0;
        let mut layer = MotionLayer::new("layer", "Layer", "VectorShape");
        layer.duration = 1.0;
        doc.add_layer(layer);

        // 100 s of audio at 1000 Hz for a 1 s layer: only the first
        // second's samples are enveloped, yielding the 10 layer frames.
        let mut samples = vec![0.0f32; 500];
        samples.extend(std::iter::repeat_n(0.9f32, 500));
        samples.extend(std::iter::repeat_n(0.9f32, 99_000));
        let applied =
            apply_audio_driven_keyframes(&mut doc, &samples, 1000).expect("apply bounded audio");
        assert_eq!(applied, 10);
        assert_eq!(doc.layers[0].scale_keys.len(), 10);
    }
}
