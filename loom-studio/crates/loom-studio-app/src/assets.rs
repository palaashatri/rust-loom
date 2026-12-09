//! Asset-kind counting and region waveform peaks for Loom Studio.

use std::collections::HashSet;

use loom_studio_core::{AudioAssetStore, AudioBuffer, StudioProject, TrackKind};

/// Count stored assets referenced by regions on tracks of one kind, so a
/// MIDI track's rendered asset is never reported as an audio asset.
pub(crate) fn asset_count_for_kind(
    project: &StudioProject,
    assets: &AudioAssetStore,
    kind: TrackKind,
) -> usize {
    let referenced: HashSet<&str> = project
        .tracks
        .iter()
        .filter(|track| track.kind == kind)
        .flat_map(|track| track.regions.iter().map(|region| region.name.as_str()))
        .collect();
    assets
        .names()
        .filter(|name| referenced.contains(name))
        .count()
}

/// Peak amplitude per bucket (0..=1) across the region's slice of its asset,
/// for the arrangement waveform bars. Missing assets render no bars.
pub(crate) fn region_peaks(
    buffer: Option<&AudioBuffer>,
    start_sample: u64,
    length_samples: u64,
) -> Vec<f32> {
    const BUCKETS: usize = 40;
    let Some(buffer) = buffer else {
        return Vec::new();
    };
    let channels = buffer.channels.max(1) as usize;
    let frames = buffer.samples.len() / channels;
    if frames == 0 || length_samples == 0 {
        return Vec::new();
    }
    let start = (start_sample as usize).min(frames);
    let end = start
        .saturating_add(length_samples as usize)
        .min(frames)
        .max(start);
    (0..BUCKETS)
        .map(|bucket| {
            let bucket_start = start + (end - start) * bucket / BUCKETS;
            let bucket_end = start + (end - start) * (bucket + 1) / BUCKETS;
            let mut peak = 0.0f32;
            for frame in bucket_start..bucket_end.max(bucket_start + 1).min(frames) {
                for channel in 0..channels {
                    let sample = buffer.samples[frame * channels + channel];
                    peak = peak.max(sample.abs());
                }
            }
            peak.clamp(0.0, 1.0)
        })
        .collect()
}
