//! Camera RAW subset: DNG develop to 8-bit sRGB.
//!
//! Supported on read: little- or big-endian TIFF/DNG, 8- or 16-bit samples,
//! compression 1 (uncompressed), 8/32946 (Deflate, TIFF Predictor 1 none or
//! 2 horizontal differencing), and 7 (lossless JPEG, ITU T.81 SOF3, single
//! interleaved scan per strip/tile, predictors 0-7, restart markers),
//! strip or tile organization, single-plane CFA mosaics (Photometric 328 /
//! LinearRaw 34892) and 3-sample linear RGB, CFA repeat patterns with R/G/B
//! codes, BlackLevel/WhiteLevel (scalar, per-pattern-cell, or per-plane),
//! AsShotNeutral white-balance gains, ActiveArea and
//! DefaultCropOrigin/DefaultCropSize. Develop is black-level subtract,
//! white-level normalize, white balance, simple bilinear demosaic (average
//! of same-colour neighbours), then sRGB gamma encoding.
//!
//! Not applied: ColorMatrix/camera-to-XYZ conversion (parsed into metadata
//! only), highlight recovery, noise reduction, and lens corrections.
//! Non-unsigned `SampleFormat`, non-default `RowInterleaveFactor`, and
//! non-default `SubTileBlockSize` images error cleanly rather than decode
//! scrambled. Lossy
//! JPEG (34892), JPEG 2000 (34712), LZW and other compressions error
//! cleanly. CR2/CR3/NEF/ARW proprietary files are detected by extension or
//! header where a reliable signature exists and return a clear
//! unsupported-format error; they are never faked.

use crate::{RgbaImage, MAX_REFERENCE_PIXELS};

mod decode;
mod inflate;
mod ljpeg;
mod tiff;

/// Metadata produced while developing a DNG.
#[derive(Debug, Clone, PartialEq)]
pub struct DngInfo {
    pub mosaic_width: u32,
    pub mosaic_height: u32,
    pub width: u32,
    pub height: u32,
    /// Representative black level in raw sample units (first sample position).
    pub black_level: f64,
    pub white_level: f64,
    /// White-balance gains actually applied, normalized so green is 1.0.
    pub wb_gains: [f32; 3],
    pub cfa_repeat_pattern_dim: (u32, u32),
    pub cfa_pattern: Vec<u8>,
    /// (left, top, right, bottom) in mosaic coordinates, if present.
    pub active_area: Option<(u32, u32, u32, u32)>,
    /// Crop origin in mosaic coordinates.
    pub crop_origin: (u32, u32),
    /// Parsed but not applied in this subset.
    pub color_matrix1: Option<[f64; 9]>,
    pub as_shot_neutral: Option<[f64; 3]>,
    pub warnings: Vec<String>,
}

/// A developed DNG: 8-bit sRGB RGBA image plus develop metadata.
#[derive(Debug, Clone)]
pub struct DngImage {
    pub image: RgbaImage,
    pub info: DngInfo,
}

use decode::{decode_chunk, decode_sample_bytes};
use tiff::{collect_ifds, pick_raw_ifd, tag_bytes, tag_values, tiff_little_endian};

/// Returns true when the bytes are a TIFF stream whose IFDs carry DNG tags.
pub fn looks_like_dng(bytes: &[u8]) -> bool {
    let Some(little) = tiff_little_endian(bytes) else {
        return false;
    };
    let Ok(ifds) = collect_ifds(bytes, little) else {
        return false;
    };
    ifds.iter()
        .any(|ifd| ifd.contains_key(&50706) || ifd.contains_key(&33422))
}

fn normalized_extension(extension: Option<&str>) -> Option<String> {
    extension.map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
}

/// Detects proprietary camera RAW formats that this subset does not decode.
/// CR2 and NEF are header-detectable; CR3 is ISO-BMFF `crx ` branded; ARW is
/// detected by extension (its header has no reliable signature).
pub fn proprietary_raw_kind(bytes: &[u8], extension: Option<&str>) -> Option<&'static str> {
    if let Some(ext) = normalized_extension(extension) {
        match ext.as_str() {
            "cr2" => return Some("CR2"),
            "cr3" => return Some("CR3"),
            "nef" => return Some("NEF"),
            "arw" => return Some("ARW"),
            _ => {}
        }
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && &bytes[8..12] == b"crx " {
        return Some("CR3");
    }
    if tiff_little_endian(bytes).is_some() && bytes.len() >= 14 {
        if &bytes[8..10] == b"CR" {
            return Some("CR2");
        }
        if &bytes[8..13] == b"NIKON" {
            return Some("NEF");
        }
    }
    None
}

/// Clear error text for a proprietary RAW kind this subset cannot decode.
pub fn unsupported_raw_message(kind: &str) -> String {
    format!(
        "unsupported proprietary camera RAW format '{kind}': Loom Photo supports DNG (uncompressed, Deflate, or lossless-JPEG; CFA mosaic or linear RGB, strips or tiles, 8/16-bit) in this subset; convert {kind} to DNG with the camera vendor tool or Adobe DNG Converter first"
    )
}

fn srgb_encode(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let encoded = if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (encoded.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn compression_name(code: u32) -> &'static str {
    match code {
        1 => "uncompressed",
        5 => "LZW",
        7 => "lossless JPEG",
        8 | 32946 => "Deflate",
        34712 => "JPEG 2000",
        34892 => "lossy JPEG",
        _ => "unknown",
    }
}

/// Develops a DNG to an 8-bit sRGB image with metadata.
pub fn decode_dng_detailed(bytes: &[u8]) -> Result<DngImage, String> {
    let mut warnings: Vec<String> = Vec::new();
    let Some(little) = tiff_little_endian(bytes) else {
        return Err("not a TIFF/DNG file (missing II/MM header)".into());
    };
    let ifds = collect_ifds(bytes, little)?;
    let Some(ifd_index) = pick_raw_ifd(&ifds) else {
        return Err(
            "no raw image IFD found (need ImageWidth/ImageLength with StripOffsets or TileOffsets)"
                .into(),
        );
    };
    let ifd = &ifds[ifd_index];
    let tag_u32 =
        |tag: u16| -> Result<Option<Vec<f64>>, String> { tag_values(bytes, little, ifd, tag) };
    let width_f = tag_u32(256)?
        .and_then(|v| v.first().copied())
        .unwrap_or(0.0);
    let height_f = tag_u32(257)?
        .and_then(|v| v.first().copied())
        .unwrap_or(0.0);
    if width_f <= 0.0 || height_f <= 0.0 {
        return Err("DNG ImageWidth/ImageLength must be positive".into());
    }
    let (mosaic_w, mosaic_h) = (width_f as u32, height_f as u32);
    let pixel_count = check_count(mosaic_w, mosaic_h)?;
    let _ = pixel_count;

    let spp = tag_u32(277)?
        .and_then(|v| v.first().copied())
        .unwrap_or(1.0) as u32;
    if spp != 1 && spp != 3 {
        return Err(format!(
            "unsupported SamplesPerPixel {spp}; subset supports 1 (CFA mosaic) or 3 (linear RGB)"
        ));
    }
    let bits_values = tag_u32(258)?.unwrap_or_default();
    if bits_values.is_empty() {
        return Err("missing BitsPerSample; subset requires explicit 8 or 16".into());
    }
    if bits_values.iter().any(|&b| b != bits_values[0]) {
        return Err(format!(
            "non-uniform BitsPerSample {bits_values:?} unsupported in subset"
        ));
    }
    let bits = bits_values[0] as u32;
    if bits != 8 && bits != 16 {
        return Err(format!(
            "unsupported BitsPerSample {bits}; subset supports 8 or 16"
        ));
    }
    // SampleFormat (339) defaults to 1 (unsigned integer). Anything else
    // (signed 2, IEEE float 3, ...) would be misread as unsigned samples,
    // e.g. half-float 0x3800 becoming 14336, so reject it up front on
    // every compression path.
    if let Some(formats) = tag_u32(339)? {
        if formats.iter().any(|&f| f != 1.0) {
            return Err(format!(
                "unsupported SampleFormat {formats:?}; subset supports unsigned integer (1) only"
            ));
        }
    }
    let compression = tag_u32(259)?
        .and_then(|v| v.first().copied())
        .unwrap_or(1.0) as u32;
    if !matches!(compression, 1 | 7 | 8 | 32946) {
        return Err(format!(
            "unsupported DNG compression {compression} ({}); subset supports uncompressed (1), lossless JPEG (7), and Deflate (8) only",
            compression_name(compression)
        ));
    }
    let predictor = tag_u32(317)?
        .and_then(|v| v.first().copied())
        .unwrap_or(1.0) as u32;
    match compression {
        8 | 32946 => {
            if predictor != 1 && predictor != 2 {
                return Err(format!(
                    "unsupported TIFF Predictor {predictor} for Deflate; subset supports 1 (none) and 2 (horizontal differencing)"
                ));
            }
        }
        7 => {
            if predictor != 1 {
                return Err(format!(
                    "TIFF Predictor {predictor} is not valid with lossless JPEG compression (7); the predictor is selected inside the JPEG stream"
                ));
            }
        }
        _ => {
            if predictor != 1 {
                return Err(format!(
                    "unsupported TIFF Predictor {predictor}; subset supports no prediction (uncompressed)"
                ));
            }
        }
    }
    if let Some(planar) = tag_u32(284)?.and_then(|v| v.first().copied()) {
        if planar != 1.0 {
            return Err(format!(
                "unsupported PlanarConfiguration {planar}; subset supports chunky (1)"
            ));
        }
    }
    // RowInterleaveFactor (50975, default 1) stores rows in interleaved
    // field order (e.g. 0,2,1,3); appending strips in file order would
    // silently swap rows while keeping the right sample count.
    if let Some(factor) = tag_u32(50975)?.and_then(|v| v.first().copied()) {
        if factor != 1.0 {
            return Err(format!(
                "unsupported RowInterleaveFactor {factor}; subset supports the default (1) only"
            ));
        }
    }
    // Pre-1.1 DNG lossless-JPEG streams store the category-16 magnitude
    // bits that modern T.81 omits. DNGBackwardVersion (50707) is the
    // oldest reader version that can decode the file, so it (falling back
    // to DNGVersion 50706) selects the reading below 1.1.0.0.
    let legacy_cat16 = {
        let backward = tag_bytes(bytes, little, ifd, 50707)?;
        let version = match &backward {
            Some(v) if v.len() >= 4 => Some(v.clone()),
            _ => tag_bytes(bytes, little, ifd, 50706)?,
        };
        matches!(version, Some(v) if v.len() >= 4
            && (v[0], v[1], v[2], v[3]) < (1, 1, 0, 0))
    };
    let photometric = tag_u32(262)?.and_then(|v| v.first().copied());
    let mut cfa_repeat: (u32, u32) = (0, 0);
    let mut cfa_pattern: Vec<u8> = Vec::new();
    if spp == 1 {
        let dims = tag_u32(33421)?.unwrap_or_default();
        if dims.len() < 2 {
            return Err("missing CFARepeatPatternDim (tag 33421) for mosaic DNG".into());
        }
        cfa_repeat = (dims[0] as u32, dims[1] as u32);
        if cfa_repeat.0 == 0 || cfa_repeat.1 == 0 || cfa_repeat.0 > 16 || cfa_repeat.1 > 16 {
            return Err(format!("unsupported CFA repeat pattern {:?}", cfa_repeat));
        }
        cfa_pattern = tag_bytes(bytes, little, ifd, 33422)?.unwrap_or_default();
        let cells = (cfa_repeat.0 * cfa_repeat.1) as usize;
        if cfa_pattern.len() != cells {
            return Err(format!(
                "CFAPattern has {} entries, expected {cells}",
                cfa_pattern.len()
            ));
        }
        if cfa_pattern.iter().any(|&c| c > 2) {
            return Err(
                "CFAPattern uses colour codes beyond R/G/B; subset supports R/G/B mosaics only"
                    .into(),
            );
        }
        if let Some(p) = photometric {
            let p = p as u32;
            if p != 328 && p != 34892 {
                return Err(format!(
                    "unsupported PhotometricInterpretation {p} for CFA mosaic (expected 328 or 34892)"
                ));
            }
        }
    } else if let Some(p) = photometric {
        let p = p as u32;
        if p != 34892 && p != 2 {
            return Err(format!(
                "unsupported PhotometricInterpretation {p} for 3-sample DNG (expected 34892 or 2)"
            ));
        }
    }

    // Assemble raw samples.
    let expected_samples = pixel_count
        .checked_mul(spp as usize)
        .ok_or("raw sample count overflow")?;
    let mut samples: Vec<u32> = Vec::with_capacity(expected_samples);
    if let (Some(offsets), Some(counts)) = (tag_u32(273)?, tag_u32(279)?) {
        let rows_per_strip = tag_u32(278)?
            .and_then(|v| v.first().copied())
            .unwrap_or(mosaic_h as f64) as usize;
        if rows_per_strip == 0 {
            return Err("RowsPerStrip must be positive".into());
        }
        if offsets.len() != counts.len() {
            return Err(format!(
                "StripOffsets/StripByteCounts length mismatch ({} vs {})",
                offsets.len(),
                counts.len()
            ));
        }
        let mut next_row = 0usize;
        for (i, (&off, &count)) in offsets.iter().zip(counts.iter()).enumerate() {
            let rows_here = rows_per_strip.min((mosaic_h as usize).saturating_sub(next_row));
            let want = rows_here * mosaic_w as usize * spp as usize;
            let ctx = format!("strip {i}");
            if compression == 1 {
                // Decode uncompressed strips straight into the destination
                // (already image-sized) instead of a second `want`-sample
                // buffer that peaks alongside it.
                let declared_bits = (count as usize)
                    .checked_mul(8)
                    .ok_or("strip byte count overflow")?;
                let needed_bits = want
                    .checked_mul(bits as usize)
                    .ok_or("sample count overflow")?;
                if declared_bits < needed_bits {
                    return Err(format!(
                        "{ctx} declares {count} bytes but {want} samples are needed"
                    ));
                }
                decode_sample_bytes(bytes, little, off as usize, want, bits, &mut samples, &ctx)?;
            } else {
                let decoded = decode_chunk(
                    bytes,
                    little,
                    off as usize,
                    count as usize,
                    want,
                    bits,
                    compression,
                    predictor,
                    mosaic_w as usize * spp as usize,
                    spp,
                    &ctx,
                    legacy_cat16,
                )?;
                samples.extend(decoded);
            }
            next_row += rows_here;
        }
        if next_row < mosaic_h as usize {
            return Err("strips do not cover the full image height".into());
        }
    } else if let (Some(offsets), Some(counts)) = (tag_u32(324)?, tag_u32(325)?) {
        let tile_w = tag_u32(322)?
            .and_then(|v| v.first().copied())
            .unwrap_or(0.0) as usize;
        let tile_h = tag_u32(323)?
            .and_then(|v| v.first().copied())
            .unwrap_or(0.0) as usize;
        if tile_w == 0 || tile_h == 0 {
            return Err("TileWidth/TileLength must be positive".into());
        }
        if offsets.len() != counts.len() {
            return Err(format!(
                "TileOffsets/TileByteCounts length mismatch ({} vs {})",
                offsets.len(),
                counts.len()
            ));
        }
        let tiles_across = (mosaic_w as usize).div_ceil(tile_w);
        let tiles_down = (mosaic_h as usize).div_ceil(tile_h);
        let needed_tiles = tiles_across
            .checked_mul(tiles_down)
            .ok_or("tile grid overflow")?;
        // Exact count: excess entries would otherwise be decompressed by
        // the loop below only to be discarded as outside the image.
        if offsets.len() != needed_tiles {
            return Err(format!(
                "tile grid needs {needed_tiles} tiles, {} offsets present",
                offsets.len()
            ));
        }
        // SubTileBlockSize (50974, default 1x1) groups tile pixels into
        // blocks before row-scan storage; placing decoded samples in
        // row-scan order would scramble a non-default tile.
        if let Some(block) = tag_u32(50974)? {
            if block.len() != 2 || block.iter().any(|&v| v != 1.0) {
                return Err(format!(
                    "unsupported SubTileBlockSize {block:?}; subset supports the default 1x1 row-scan order only"
                ));
            }
        }
        // Cap the padded tile before any decoder allocates against it: the
        // image pixel limit does not bound a huge declared tile on a small
        // image. Ordinary edge tiles legitimately pad past the image, so
        // the limit applies to the padded tile dimensions themselves.
        let tile_pixels = tile_w
            .checked_mul(tile_h)
            .ok_or("tile pixel count overflow")?;
        if tile_pixels > MAX_REFERENCE_PIXELS {
            return Err(format!(
                "DNG tile is {tile_pixels} pixels ({tile_w}x{tile_h}); limit is {MAX_REFERENCE_PIXELS}"
            ));
        }
        samples = vec![0u32; expected_samples];
        let tile_samples = tile_pixels
            .checked_mul(spp as usize)
            .ok_or("tile sample count overflow")?;
        for (idx, (&off, &count)) in offsets.iter().zip(counts.iter()).enumerate() {
            let tile = decode_chunk(
                bytes,
                little,
                off as usize,
                count as usize,
                tile_samples,
                bits,
                compression,
                predictor,
                tile_w * spp as usize,
                spp,
                &format!("tile {idx}"),
                legacy_cat16,
            )?;
            let (tx, ty) = (idx % tiles_across, idx / tiles_across);
            for dy in 0..tile_h {
                let gy = ty * tile_h + dy;
                if gy >= mosaic_h as usize {
                    break;
                }
                for dx in 0..tile_w {
                    let gx = tx * tile_w + dx;
                    if gx >= mosaic_w as usize {
                        break;
                    }
                    for c in 0..spp as usize {
                        samples[(gy * mosaic_w as usize + gx) * spp as usize + c] =
                            tile[(dy * tile_w + dx) * spp as usize + c];
                    }
                }
            }
        }
    } else {
        return Err("missing StripOffsets/StripByteCounts or TileOffsets/TileByteCounts".into());
    }
    if samples.len() < expected_samples {
        return Err("raw sample data is shorter than ImageWidth x ImageLength".into());
    }

    // Black/white levels.
    let black_repeat = tag_u32(50713)?.unwrap_or_default();
    let black_vec = tag_u32(50714)?.unwrap_or_default();
    let white_vec = tag_u32(50717)?.unwrap_or_default();
    let default_white = ((1u64 << bits) - 1) as f64;
    let plane_colors = tag_bytes(bytes, little, ifd, 50710)?.unwrap_or_else(|| vec![0, 1, 2]);
    let level_at = |vec: &[f64],
                    x: usize,
                    y: usize,
                    color: usize,
                    pattern_index: usize,
                    repeat: (usize, usize)|
     -> Option<f64> {
        if vec.is_empty() {
            return None;
        }
        if repeat.0 > 0 && repeat.1 > 0 && vec.len() == repeat.0 * repeat.1 {
            return Some(vec[(y % repeat.0) * repeat.1 + (x % repeat.1)]);
        }
        if spp == 1 && !cfa_pattern.is_empty() && vec.len() == cfa_pattern.len() {
            return Some(vec[pattern_index]);
        }
        if vec.len() == plane_colors.len() && vec.len() == 3 {
            for (i, code) in plane_colors.iter().enumerate() {
                if *code as usize == color {
                    return Some(vec[i]);
                }
            }
        }
        Some(vec[0])
    };
    let black_repeat_dims = if black_repeat.len() >= 2 {
        (black_repeat[0] as usize, black_repeat[1] as usize)
    } else {
        (0, 0)
    };
    let cfa_repeat_usize = (cfa_repeat.0 as usize, cfa_repeat.1 as usize);
    let color_at = |x: usize, y: usize| -> usize {
        if spp == 3 {
            0
        } else {
            cfa_pattern[(y % cfa_repeat_usize.0) * cfa_repeat_usize.1 + (x % cfa_repeat_usize.1)]
                as usize
        }
    };
    let pattern_index_at = |x: usize, y: usize| -> usize {
        if spp == 3 {
            0
        } else {
            (y % cfa_repeat_usize.0) * cfa_repeat_usize.1 + (x % cfa_repeat_usize.1)
        }
    };
    let sample_black = |x: usize, y: usize| -> f64 {
        level_at(
            &black_vec,
            x,
            y,
            color_at(x, y),
            pattern_index_at(x, y),
            black_repeat_dims,
        )
        .unwrap_or(0.0)
    };
    let sample_white = |x: usize, y: usize| -> f64 {
        level_at(
            &white_vec,
            x,
            y,
            color_at(x, y),
            pattern_index_at(x, y),
            cfa_repeat_usize,
        )
        .unwrap_or(default_white)
    };

    // White balance gains by colour code, normalized so green is 1.0.
    let neutrals = tag_u32(50728)?;
    let mut gains = [1.0f32; 3];
    let mut as_shot_neutral: Option<[f64; 3]> = None;
    match &neutrals {
        Some(values) if values.len() >= 3 && values[..3].iter().all(|v| *v > 0.0 && v.is_finite()) => {
            as_shot_neutral = Some([values[0], values[1], values[2]]);
            for (code, gain) in gains.iter_mut().enumerate() {
                if let Some(pos) = plane_colors.iter().position(|&c| c as usize == code) {
                    if pos < 3 {
                        *gain = (1.0 / values[pos]) as f32;
                    }
                }
            }
            if gains[1] > 0.0 {
                let g = gains[1];
                gains.iter_mut().for_each(|v| *v /= g);
            }
        }
        Some(_) => warnings.push(
            "AsShotNeutral is present but unusable (needs three positive values); white-balance gains are 1.0"
                .into(),
        ),
        None => warnings.push(
            "AsShotNeutral absent; white-balance gains are 1.0".into(),
        ),
    }
    let color_matrix1: Option<[f64; 9]> = tag_u32(50721)?.and_then(|v| {
        if v.len() >= 9 {
            Some([v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8]])
        } else {
            None
        }
    });
    if color_matrix1.is_none() {
        warnings.push("ColorMatrix1 absent; develop operates in camera colour space".into());
    } else {
        warnings.push(
            "ColorMatrix1 is parsed but not applied in this subset; output is camera-space RGB with white balance and sRGB gamma"
                .into(),
        );
    }

    // Crop rectangle in mosaic coordinates.
    let active_area = tag_u32(50829)?.and_then(|v| {
        if v.len() >= 4 {
            Some((v[1] as i64, v[0] as i64, v[3] as i64, v[2] as i64))
        } else {
            None
        }
    });
    let (mut crop_left, mut crop_top, mut crop_right, mut crop_bottom) =
        (0i64, 0i64, mosaic_w as i64, mosaic_h as i64);
    if let Some((al, at, ar, ab)) = active_area {
        crop_left = crop_left.max(al);
        crop_top = crop_top.max(at);
        crop_right = crop_right.min(ar);
        crop_bottom = crop_bottom.min(ab);
    }
    let (active_left, active_top) = (crop_left, crop_top);
    let crop_origin_tag = tag_u32(50719)?;
    let crop_size_tag = tag_u32(50720)?;
    if let (Some(origin), Some(size)) = (&crop_origin_tag, &crop_size_tag) {
        if origin.len() >= 2 && size.len() >= 2 && size[0] > 0.0 && size[1] > 0.0 {
            let (size_w, size_h) = (size[0] as i64, size[1] as i64);
            let origin_x = active_left + origin[0] as i64;
            let origin_y = active_top + origin[1] as i64;
            crop_left = origin_x.clamp(0, mosaic_w as i64);
            crop_top = origin_y.clamp(0, mosaic_h as i64);
            crop_right = (origin_x + size_w).min(mosaic_w as i64).max(crop_left);
            crop_bottom = (origin_y + size_h).min(mosaic_h as i64).max(crop_top);
        } else {
            warnings
                .push("DefaultCropOrigin/DefaultCropSize present but invalid; crop ignored".into());
        }
    } else if crop_origin_tag.is_some() || crop_size_tag.is_some() {
        warnings.push("only one of DefaultCropOrigin/DefaultCropSize present; crop ignored".into());
    }
    if crop_right <= crop_left || crop_bottom <= crop_top {
        return Err("DNG crop/active area is empty".into());
    }
    let out_w = (crop_right - crop_left) as u32;
    let out_h = (crop_bottom - crop_top) as u32;
    check_count(out_w, out_h)?;

    // Normalized (pre-white-balance) samples over the crop.
    let ncw = out_w as usize;
    let nch = out_h as usize;
    let mut normalized = vec![0.0f32; ncw * nch * spp as usize];
    for oy in 0..nch {
        let y = (crop_top as usize) + oy;
        for ox in 0..ncw {
            let x = (crop_left as usize) + ox;
            let black = sample_black(x, y);
            let white = sample_white(x, y);
            let denom = (white - black).max(1.0);
            if spp == 1 {
                let v = samples[y * mosaic_w as usize + x] as f64;
                normalized[oy * ncw + ox] = (((v - black) / denom).clamp(0.0, 1.0)) as f32;
            } else {
                for c in 0..3 {
                    let v = samples[(y * mosaic_w as usize + x) * 3 + c] as f64;
                    normalized[(oy * ncw + ox) * 3 + c] =
                        (((v - black) / denom).clamp(0.0, 1.0)) as f32;
                }
            }
        }
    }

    let mut image = RgbaImage::transparent(out_w, out_h)?;
    if spp == 3 {
        for i in 0..ncw * nch {
            for c in 0..3 {
                image.pixels[i * 4 + c] = srgb_encode(normalized[i * 3 + c] * gains[c]);
            }
            image.pixels[i * 4 + 3] = 255;
        }
    } else {
        let norm_at = |ox: usize, oy: usize| normalized[oy * ncw + ox];
        for oy in 0..nch {
            let y = crop_top as usize + oy;
            for ox in 0..ncw {
                let x = crop_left as usize + ox;
                let own = color_at(x, y);
                let idx = oy * ncw + ox;
                for (c, &gain) in gains.iter().enumerate() {
                    let value = if c == own {
                        norm_at(ox, oy)
                    } else {
                        let mut found: Option<f32> = None;
                        for radius in [1i64, 2, 3] {
                            let (mut sum, mut count) = (0.0f32, 0u32);
                            for dy in -radius..=radius {
                                for dx in -radius..=radius {
                                    if dx == 0 && dy == 0 {
                                        continue;
                                    }
                                    let nx = ox as i64 + dx;
                                    let ny = oy as i64 + dy;
                                    if nx < 0 || ny < 0 || nx >= ncw as i64 || ny >= nch as i64 {
                                        continue;
                                    }
                                    let (gx, gy) = (
                                        crop_left as usize + nx as usize,
                                        crop_top as usize + ny as usize,
                                    );
                                    if color_at(gx, gy) == c {
                                        sum += norm_at(nx as usize, ny as usize);
                                        count += 1;
                                    }
                                }
                            }
                            if count > 0 {
                                found = Some(sum / count as f32);
                                break;
                            }
                        }
                        found.unwrap_or(0.0)
                    };
                    image.pixels[idx * 4 + c] = srgb_encode(value * gain);
                }
                image.pixels[idx * 4 + 3] = 255;
            }
        }
    }

    Ok(DngImage {
        image,
        info: DngInfo {
            mosaic_width: mosaic_w,
            mosaic_height: mosaic_h,
            width: out_w,
            height: out_h,
            black_level: sample_black(crop_left as usize, crop_top as usize),
            white_level: sample_white(crop_left as usize, crop_top as usize),
            wb_gains: gains,
            cfa_repeat_pattern_dim: cfa_repeat,
            cfa_pattern: cfa_pattern.clone(),
            active_area: active_area.map(|(l, t, r, b)| {
                (
                    l.clamp(0, mosaic_w as i64) as u32,
                    t.clamp(0, mosaic_h as i64) as u32,
                    r.clamp(0, mosaic_w as i64) as u32,
                    b.clamp(0, mosaic_h as i64) as u32,
                )
            }),
            crop_origin: (crop_left.max(0) as u32, crop_top.max(0) as u32),
            color_matrix1,
            as_shot_neutral,
            warnings,
        },
    })
}

fn check_count(w: u32, h: u32) -> Result<usize, String> {
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or("DNG dimensions overflow")?;
    if w == 0 || h == 0 {
        return Err("DNG dimensions must be non-zero".into());
    }
    if pixels > MAX_REFERENCE_PIXELS {
        return Err(format!(
            "DNG has {pixels} pixels; limit is {MAX_REFERENCE_PIXELS}"
        ));
    }
    Ok(pixels)
}

/// Develops a DNG (uncompressed, Deflate, or lossless JPEG) to 8-bit sRGB.
pub fn decode_dng(bytes: &[u8]) -> Result<RgbaImage, String> {
    Ok(decode_dng_detailed(bytes)?.image)
}

/// Decodes a RAW/DNG buffer. Proprietary CMOS formats error with guidance.
pub fn decode_raw(bytes: &[u8], extension: Option<&str>) -> Result<RgbaImage, String> {
    if let Some(kind) = proprietary_raw_kind(bytes, extension) {
        return Err(unsupported_raw_message(kind));
    }
    if looks_like_dng(bytes) {
        return decode_dng(bytes);
    }
    if tiff_little_endian(bytes).is_some() {
        return Err(
            "TIFF file without DNG raw tags is not supported as camera RAW; supported: DNG (uncompressed/Deflate/lossless JPEG, CFA mosaic or linear RGB)"
                .into(),
        );
    }
    Err("not a DNG or known proprietary RAW file; supported RAW input: DNG (uncompressed/Deflate/lossless JPEG)".into())
}

/// Sniffing raster decoder used by the core import path: PSD (merged or
/// composited layers), DNG, then the `image` crate formats (PNG/JPEG/WebP).
/// Proprietary RAW signatures error clearly instead of falling through.
pub fn decode_raster_any(bytes: &[u8], extension: Option<&str>) -> Result<RgbaImage, String> {
    if let Some(kind) = proprietary_raw_kind(bytes, extension) {
        return Err(unsupported_raw_message(kind));
    }
    if bytes.starts_with(b"8BPS") || normalized_extension(extension).as_deref() == Some("psd") {
        return crate::psd::decode_psd_merged(bytes);
    }
    if looks_like_dng(bytes) {
        return decode_dng(bytes);
    }
    if tiff_little_endian(bytes).is_some() {
        return Err(
            "TIFF file without DNG raw tags is not supported; supported: DNG (uncompressed/Deflate/lossless JPEG), PSD, PNG, JPEG, WebP"
                .into(),
        );
    }
    let decoded = image::load_from_memory(bytes)
        .map_err(|error| format!("decode image: {error}"))?
        .into_rgba8();
    let result = RgbaImage {
        width: decoded.width(),
        height: decoded.height(),
        pixels: decoded.into_raw(),
    };
    result.validate()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    enum Layout {
        Strips { rows_per_strip: u32 },
        Tiles { tile_w: u32, tile_h: u32 },
    }

    struct Opts {
        little: bool,
        compression: u16,
        /// TIFF Predictor for Deflate (1/2); lossless-JPEG predictor for Compression=7.
        predictor: u16,
        /// DRI restart interval for the lossless-JPEG test encoder (0 = none).
        restart_interval: u32,
        black: u16,
        white: u32,
        neutrals: Option<[(u32, u32); 3]>,
        active: Option<[u32; 4]>,
        crop_origin: Option<[u16; 2]>,
        crop_size: Option<[u16; 2]>,
        color_matrix1: bool,
        layout: Layout,
        sample_format: Option<u16>,
        row_interleave: Option<u16>,
        sub_tile_block: Option<[u16; 2]>,
        dng_backward: Option<[u8; 4]>,
        legacy_ljpeg_cat16: bool,
    }

    impl Default for Opts {
        fn default() -> Self {
            Self {
                little: true,
                compression: 1,
                predictor: 1,
                restart_interval: 0,
                black: 0,
                white: 65535,
                neutrals: Some([(1, 1), (1, 1), (1, 1)]),
                active: None,
                crop_origin: None,
                crop_size: None,
                color_matrix1: false,
                layout: Layout::Strips {
                    rows_per_strip: 1000,
                },
                sample_format: None,
                row_interleave: None,
                sub_tile_block: None,
                dng_backward: None,
                legacy_ljpeg_cat16: false,
            }
        }
    }

    fn enc16(v: u16, little: bool) -> [u8; 2] {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    }
    fn enc32(v: u32, little: bool) -> [u8; 4] {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    }
    fn enc_i32(v: i32, little: bool) -> [u8; 4] {
        enc32(v as u32, little)
    }

    fn value_u16s(vals: &[u16], little: bool) -> Vec<u8> {
        let mut b = Vec::new();
        for v in vals {
            b.extend_from_slice(&enc16(*v, little));
        }
        b
    }
    fn value_u32s(vals: &[u32], little: bool) -> Vec<u8> {
        let mut b = Vec::new();
        for v in vals {
            b.extend_from_slice(&enc32(*v, little));
        }
        b
    }
    fn value_rationals(vals: &[(u32, u32)], little: bool) -> Vec<u8> {
        let mut b = Vec::new();
        for (n, d) in vals {
            b.extend_from_slice(&enc32(*n, little));
            b.extend_from_slice(&enc32(*d, little));
        }
        b
    }
    fn value_srational_identity(little: bool) -> Vec<u8> {
        let vals: [[i32; 2]; 9] = [
            [1, 1],
            [0, 1],
            [0, 1],
            [0, 1],
            [1, 1],
            [0, 1],
            [0, 1],
            [0, 1],
            [1, 1],
        ];
        let mut b = Vec::new();
        for [n, d] in vals {
            b.extend_from_slice(&enc_i32(n, little));
            b.extend_from_slice(&enc_i32(d, little));
        }
        b
    }

    fn build_blobs(
        w: u32,
        h: u32,
        samples: &[u16],
        little: bool,
        layout: Layout,
    ) -> (Vec<Vec<u8>>, u16, u16, Vec<u32>) {
        // Returns (blobs, rows_per_strip or tile_w, tile_h, blob_sample_counts)
        let mut blobs: Vec<Vec<u8>> = Vec::new();
        match layout {
            Layout::Strips { rows_per_strip } => {
                let mut row = 0u32;
                while row < h {
                    let rows = rows_per_strip.min(h - row);
                    let mut blob = Vec::new();
                    for y in row..row + rows {
                        for x in 0..w {
                            blob.extend_from_slice(&enc16(samples[(y * w + x) as usize], little));
                        }
                    }
                    blobs.push(blob);
                    row += rows;
                }
                (blobs, rows_per_strip as u16, 0, vec![])
            }
            Layout::Tiles { tile_w, tile_h } => {
                let mut ty = 0u32;
                while ty < h {
                    let mut tx = 0u32;
                    while tx < w {
                        let mut blob = Vec::new();
                        for dy in 0..tile_h {
                            for dx in 0..tile_w {
                                let (gx, gy) = (tx + dx, ty + dy);
                                let v = if gx < w && gy < h {
                                    samples[(gy * w + gx) as usize]
                                } else {
                                    0
                                };
                                blob.extend_from_slice(&enc16(v, little));
                            }
                        }
                        blobs.push(blob);
                        tx += tile_w;
                    }
                    ty += tile_h;
                }
                (blobs, tile_w as u16, tile_h as u16, vec![])
            }
        }
    }

    fn blob_u16s(blob: &[u8], little: bool) -> Vec<u16> {
        blob.as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if little {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect()
    }

    fn u16s_blob(samples: &[u16], little: bool) -> Vec<u8> {
        let mut blob = Vec::with_capacity(samples.len() * 2);
        for &v in samples {
            blob.extend_from_slice(&enc16(v, little));
        }
        blob
    }

    /// Re-encodes raw sample blobs under the compression named by `opts`
    /// (Deflate via flate2, lossless JPEG via the ljpeg test encoder).
    fn transform_blobs(blobs: Vec<Vec<u8>>, opts: &Opts, row_len: usize) -> Vec<Vec<u8>> {
        use std::io::Write;
        blobs
            .into_iter()
            .map(|blob| match opts.compression {
                8 | 32946 => {
                    let mut samples = blob_u16s(&blob, opts.little);
                    if opts.predictor == 2 {
                        for row in samples.chunks_exact_mut(row_len) {
                            let mut prev = row[0];
                            for v in &mut row[1..] {
                                let cur = *v;
                                *v = cur.wrapping_sub(prev);
                                prev = cur;
                            }
                        }
                    }
                    let raw = u16s_blob(&samples, opts.little);
                    let mut encoder =
                        flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                    encoder.write_all(&raw).expect("zlib test encode");
                    encoder.finish().expect("zlib test finish")
                }
                7 => {
                    let samples = blob_u16s(&blob, opts.little);
                    if opts.legacy_ljpeg_cat16 {
                        super::ljpeg::test_encoder::encode_legacy_cat16(
                            &samples,
                            row_len,
                            16,
                            opts.predictor as u32,
                            opts.restart_interval,
                        )
                    } else {
                        super::ljpeg::test_encoder::encode(
                            &samples,
                            row_len,
                            16,
                            opts.predictor as u32,
                            opts.restart_interval,
                        )
                    }
                }
                _ => blob,
            })
            .collect()
    }

    fn build_dng(
        w: u32,
        h: u32,
        repeat: (u16, u16),
        pattern: &[u8],
        samples: &[u16],
        opts: &Opts,
    ) -> Vec<u8> {
        let little = opts.little;
        let (raw_blobs, dim_a, dim_b, _unused) = build_blobs(w, h, samples, little, opts.layout);
        let row_len = match opts.layout {
            Layout::Strips { .. } => w as usize,
            Layout::Tiles { tile_w, .. } => tile_w as usize,
        };
        let blobs = transform_blobs(raw_blobs, opts, row_len);
        let is_tiles = matches!(opts.layout, Layout::Tiles { .. });
        struct Entry {
            tag: u16,
            ty: u16,
            count: u32,
            bytes: Vec<u8>,
        }
        let mut entries: Vec<Entry> = Vec::new();
        let push_entry = |entries: &mut Vec<Entry>, tag: u16, ty: u16, bytes: Vec<u8>| {
            let count = match ty {
                1 | 2 | 7 => bytes.len() as u32,
                3 | 8 => (bytes.len() / 2) as u32,
                4 | 9 | 11 => (bytes.len() / 4) as u32,
                5 | 10 => (bytes.len() / 8) as u32,
                _ => bytes.len() as u32,
            };
            entries.push(Entry {
                tag,
                ty,
                count,
                bytes,
            });
        };
        push_entry(&mut entries, 256, 4, value_u32s(&[w], little));
        push_entry(&mut entries, 257, 4, value_u32s(&[h], little));
        push_entry(&mut entries, 258, 3, value_u16s(&[16], little));
        push_entry(
            &mut entries,
            259,
            3,
            value_u16s(&[opts.compression], little),
        );
        push_entry(&mut entries, 262, 3, value_u16s(&[328], little));
        // Placeholder for offsets (patched below once blob layout is known).
        let offsets_tag = if is_tiles { 324 } else { 273 };
        entries.push(Entry {
            tag: offsets_tag,
            ty: 4,
            count: blobs.len() as u32,
            bytes: vec![0u8; blobs.len() * 4],
        });
        push_entry(&mut entries, 277, 3, value_u16s(&[1], little));
        if is_tiles {
            push_entry(&mut entries, 322, 4, value_u32s(&[dim_a as u32], little));
            push_entry(&mut entries, 323, 4, value_u32s(&[dim_b as u32], little));
        } else {
            push_entry(&mut entries, 278, 4, value_u32s(&[dim_a as u32], little));
        }
        let counts_tag = if is_tiles { 325 } else { 279 };
        push_entry(
            &mut entries,
            counts_tag,
            4,
            value_u32s(
                &blobs.iter().map(|b| b.len() as u32).collect::<Vec<_>>(),
                little,
            ),
        );
        push_entry(&mut entries, 284, 3, value_u16s(&[1], little));
        if opts.predictor != 1 && opts.compression != 7 {
            push_entry(&mut entries, 317, 3, value_u16s(&[opts.predictor], little));
        }
        push_entry(
            &mut entries,
            33421,
            3,
            value_u16s(&[repeat.0, repeat.1], little),
        );
        push_entry(&mut entries, 33422, 1, pattern.to_vec());
        push_entry(&mut entries, 50706, 1, vec![1, 4, 0, 0]);
        push_entry(&mut entries, 50714, 3, value_u16s(&[opts.black], little));
        push_entry(&mut entries, 50717, 4, value_u32s(&[opts.white], little));
        if let Some(neutrals) = &opts.neutrals {
            push_entry(&mut entries, 50728, 5, value_rationals(neutrals, little));
        }
        if let Some(active) = &opts.active {
            push_entry(&mut entries, 50829, 4, value_u32s(active, little));
        }
        if let Some(origin) = &opts.crop_origin {
            push_entry(&mut entries, 50719, 3, value_u16s(origin, little));
        }
        if let Some(size) = &opts.crop_size {
            push_entry(&mut entries, 50720, 3, value_u16s(size, little));
        }
        if opts.color_matrix1 {
            push_entry(&mut entries, 50721, 10, value_srational_identity(little));
        }
        if let Some(f) = opts.sample_format {
            push_entry(&mut entries, 339, 3, value_u16s(&[f], little));
        }
        if let Some(f) = opts.row_interleave {
            push_entry(&mut entries, 50975, 3, value_u16s(&[f], little));
        }
        if let Some(b) = opts.sub_tile_block {
            push_entry(&mut entries, 50974, 3, value_u16s(&b, little));
        }
        if let Some(v) = opts.dng_backward {
            push_entry(&mut entries, 50707, 1, v.to_vec());
        }
        entries.sort_by_key(|e| e.tag);
        let offsets_entry = entries
            .iter()
            .position(|e| e.tag == offsets_tag)
            .expect("offsets entry present");
        let ifd_size = 2 + entries.len() * 12 + 4;
        let external_len: usize = entries
            .iter()
            .filter(|e| e.bytes.len() > 4)
            .map(|e| e.bytes.len())
            .sum();
        let blob_base = 8 + ifd_size + external_len;
        let mut blob_offsets = Vec::new();
        let mut cursor = blob_base;
        for blob in &blobs {
            blob_offsets.push(cursor as u32);
            cursor += blob.len();
        }
        entries[offsets_entry].bytes = value_u32s(&blob_offsets, little);

        let mut external: Vec<u8> = Vec::new();
        let mut external_offsets: Vec<Option<u32>> = Vec::new();
        for entry in &entries {
            if entry.bytes.len() > 4 {
                external_offsets.push(Some((8 + ifd_size + external.len()) as u32));
                external.extend_from_slice(&entry.bytes);
            } else {
                external_offsets.push(None);
            }
        }
        let mut out: Vec<u8> = Vec::new();
        if little {
            out.extend_from_slice(b"II");
        } else {
            out.extend_from_slice(b"MM");
        }
        out.extend_from_slice(&enc16(42, little));
        out.extend_from_slice(&enc32(8, little));
        out.extend_from_slice(&enc16(entries.len() as u16, little));
        for (entry, ext_off) in entries.iter().zip(external_offsets.iter()) {
            out.extend_from_slice(&enc16(entry.tag, little));
            out.extend_from_slice(&enc16(entry.ty, little));
            out.extend_from_slice(&enc32(entry.count, little));
            if let Some(off) = ext_off {
                out.extend_from_slice(&enc32(*off, little));
            } else {
                let mut field = entry.bytes.clone();
                field.resize(4, 0);
                out.extend_from_slice(&field);
            }
        }
        out.extend_from_slice(&enc32(0, little));
        out.extend_from_slice(&external);
        for blob in &blobs {
            out.extend_from_slice(blob);
        }
        out
    }

    const RGGB: [u8; 4] = [0, 1, 1, 2];

    #[test]
    fn neutral_gray_mosaic_develops_to_gray() {
        let samples = vec![32768u16; 64];
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &Opts::default());
        let developed = decode_dng_detailed(&bytes).expect("decode gray");
        assert_eq!((developed.info.width, developed.info.height), (8, 8));
        let center = developed.image.pixel(4, 4).expect("center");
        assert!(
            center[0].abs_diff(center[1]) <= 1 && center[1].abs_diff(center[2]) <= 1,
            "neutral gray must stay gray, got {center:?}"
        );
        // Linear 0.5 -> sRGB ~187.5.
        assert!((188i32 - center[0] as i32).abs() <= 2, "gray {center:?}");
        assert_eq!(center[3], 255);
    }

    #[test]
    fn saturated_red_patch_dominates_red_channel() {
        let mut samples = Vec::with_capacity(64);
        // RGGB: index pattern position (y%2)*2 + x%2 ; R at even/even.
        for y in 0..8u32 {
            for x in 0..8u32 {
                let color = RGGB[((y % 2) * 2 + (x % 2)) as usize];
                samples.push(if color == 0 { 60000 } else { 8000 });
            }
        }
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &Opts::default());
        let img = decode_dng(&bytes).expect("decode red");
        let center = img.pixel(4, 4).expect("center");
        assert!(
            center[0] > center[1] + 40 && center[0] > center[2] + 40,
            "red-dominant patch must keep red dominant, got {center:?}"
        );
    }

    #[test]
    fn white_balance_and_black_level_make_neutral_ratios_gray() {
        // Neutrals R=0.5,G=1,B=0.5; gray scene linear 0.25 with black 1000, white 65000.
        let mut samples = Vec::with_capacity(64);
        for y in 0..8u32 {
            for x in 0..8u32 {
                let color = RGGB[((y % 2) * 2 + (x % 2)) as usize];
                let neutral = if color == 1 { 1.0f64 } else { 0.5 };
                samples.push((1000.0 + 0.25 * neutral * 64000.0) as u16);
            }
        }
        let opts = Opts {
            black: 1000,
            white: 65000,
            neutrals: Some([(1, 2), (1, 1), (1, 2)]),
            ..Opts::default()
        };
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &opts);
        let developed = decode_dng_detailed(&bytes).expect("decode wb");
        assert!(
            (developed.info.wb_gains[0] - 2.0).abs() < 0.01,
            "{:?}",
            developed.info.wb_gains
        );
        assert!((developed.info.wb_gains[1] - 1.0).abs() < 0.01);
        assert!((developed.info.wb_gains[2] - 2.0).abs() < 0.01);
        assert_eq!(developed.info.black_level, 1000.0);
        let center = developed.image.pixel(4, 4).expect("center");
        assert!(
            center[0].abs_diff(center[1]) <= 2 && center[1].abs_diff(center[2]) <= 2,
            "WB-corrected neutral must be gray, got {center:?}"
        );
    }

    #[test]
    fn active_area_and_default_crop_shrink_output() {
        let samples = vec![30000u16; 64];
        let opts = Opts {
            active: Some([1, 1, 7, 7]),
            ..Opts::default()
        };
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &opts);
        let developed = decode_dng_detailed(&bytes).expect("active area");
        assert_eq!((developed.info.width, developed.info.height), (6, 6));
        assert_eq!(developed.info.crop_origin, (1, 1));

        let opts = Opts {
            active: Some([1, 1, 7, 7]),
            crop_origin: Some([1, 1]),
            crop_size: Some([4, 4]),
            ..Opts::default()
        };
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &opts);
        let developed = decode_dng_detailed(&bytes).expect("default crop");
        assert_eq!((developed.info.width, developed.info.height), (4, 4));
        assert_eq!(developed.info.crop_origin, (2, 2));
    }

    #[test]
    fn big_endian_multistrip_gradient() {
        let (w, h) = (8u32, 4u32);
        let mut samples = Vec::new();
        for y in 0..h {
            for x in 0..w {
                samples.push((x * 6000 + y * 1000).min(65000) as u16);
            }
        }
        let opts = Opts {
            little: false,
            layout: Layout::Strips { rows_per_strip: 2 },
            ..Opts::default()
        };
        let bytes = build_dng(w, h, (2, 2), &RGGB, &samples, &opts);
        let img = decode_dng(&bytes).expect("MM multistrip");
        assert_eq!((img.width, img.height), (8, 4));
        let left = img.pixel(0, 1).expect("left");
        let right = img.pixel(7, 1).expect("right");
        let left_luma = left[0] as i32 + left[1] as i32 + left[2] as i32;
        let right_luma = right[0] as i32 + right[1] as i32 + right[2] as i32;
        assert!(
            right_luma > left_luma,
            "gradient must brighten: {left:?} -> {right:?}"
        );
    }

    #[test]
    fn tiled_dng_decodes() {
        let samples = vec![32768u16; 64];
        let opts = Opts {
            layout: Layout::Tiles {
                tile_w: 4,
                tile_h: 4,
            },
            ..Opts::default()
        };
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &opts);
        let img = decode_dng(&bytes).expect("tiled");
        assert_eq!((img.width, img.height), (8, 8));
        let p = img.pixel(3, 3).expect("pixel");
        assert!(
            p[0].abs_diff(p[1]) <= 1 && p[1].abs_diff(p[2]) <= 1,
            "{p:?}"
        );
    }

    #[test]
    fn unsupported_compression_errors_cleanly() {
        // 34712 is JPEG 2000 (not lossless JPEG); still rejected by name.
        let samples = vec![1000u16; 16];
        let opts = Opts {
            compression: 34712,
            ..Opts::default()
        };
        let bytes = build_dng(4, 4, (2, 2), &RGGB, &samples, &opts);
        let err = decode_dng(&bytes).unwrap_err();
        assert!(err.contains("34712") && err.contains("JPEG 2000"), "{err}");
    }

    fn gradient(w: u32, h: u32) -> Vec<u16> {
        let mut samples = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                samples.push((x * 6000 + y * 1000).min(65000) as u16);
            }
        }
        samples
    }

    #[test]
    fn deflate_strip_matches_uncompressed() {
        let samples = gradient(8, 4);
        let plain = build_dng(8, 4, (2, 2), &RGGB, &samples, &Opts::default());
        for predictor in [1u16, 2] {
            let opts = Opts {
                compression: 8,
                predictor,
                ..Opts::default()
            };
            let bytes = build_dng(8, 4, (2, 2), &RGGB, &samples, &opts);
            assert_eq!(
                decode_dng(&bytes).expect("deflate strip").pixels,
                decode_dng(&plain).expect("plain strip").pixels,
                "predictor {predictor}"
            );
        }
    }

    #[test]
    fn deflate_tiles_with_predictor_match_uncompressed() {
        let samples = gradient(8, 8);
        let layout = Layout::Tiles {
            tile_w: 4,
            tile_h: 4,
        };
        let plain_opts = Opts {
            layout,
            ..Opts::default()
        };
        let plain = build_dng(8, 8, (2, 2), &RGGB, &samples, &plain_opts);
        let opts = Opts {
            compression: 32946,
            predictor: 2,
            ..plain_opts
        };
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &opts);
        assert_eq!(
            decode_dng(&bytes).expect("deflate tiles").pixels,
            decode_dng(&plain).expect("plain tiles").pixels
        );
    }

    #[test]
    fn lossless_jpeg_strip_matches_uncompressed() {
        let samples = gradient(8, 4);
        let plain = build_dng(8, 4, (2, 2), &RGGB, &samples, &Opts::default());
        let opts = Opts {
            compression: 7,
            ..Opts::default()
        };
        let bytes = build_dng(8, 4, (2, 2), &RGGB, &samples, &opts);
        assert_eq!(
            decode_dng(&bytes).expect("lossless jpeg strip").pixels,
            decode_dng(&plain).expect("plain strip").pixels
        );
    }

    #[test]
    fn lossless_jpeg_tiles_predictor7_restarts_match_uncompressed() {
        let samples = gradient(8, 8);
        let layout = Layout::Tiles {
            tile_w: 4,
            tile_h: 4,
        };
        let plain_opts = Opts {
            layout,
            ..Opts::default()
        };
        let plain = build_dng(8, 8, (2, 2), &RGGB, &samples, &plain_opts);
        let opts = Opts {
            compression: 7,
            predictor: 7,
            restart_interval: 5,
            ..plain_opts
        };
        let bytes = build_dng(8, 8, (2, 2), &RGGB, &samples, &opts);
        assert_eq!(
            decode_dng(&bytes).expect("lossless jpeg tiles").pixels,
            decode_dng(&plain).expect("plain tiles").pixels
        );
    }

    #[test]
    fn corrupt_deflate_and_truncated_ljpeg_error_cleanly() {
        let samples = gradient(8, 4);
        let opts = Opts {
            compression: 8,
            ..Opts::default()
        };
        let mut bytes = build_dng(8, 4, (2, 2), &RGGB, &samples, &opts);
        // Corrupt the trailing zlib Adler-32 of the (single) strip blob.
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        assert!(decode_dng(&bytes).is_err(), "corrupt deflate must error");

        // Truncated lossless-JPEG entropy data errors rather than panicking.
        let stream = super::ljpeg::test_encoder::encode(&samples, 8, 16, 1, 0);
        let cut = stream.len() / 2;
        assert!(
            super::ljpeg::decode_lossless_jpeg(&stream[..cut], samples.len(), 16, "test", false)
                .is_err(),
            "truncated lossless JPEG must error"
        );
        // 8-bit precision path round-trips directly.
        let small: Vec<u16> = vec![0, 40, 90, 200, 30, 60, 120, 255];
        let stream8 = super::ljpeg::test_encoder::encode(&small, 4, 8, 4, 0);
        let decoded = super::ljpeg::decode_lossless_jpeg(&stream8, small.len(), 8, "test", false)
            .expect("8-bit");
        assert_eq!(
            decoded,
            small.iter().map(|&v| v as u32).collect::<Vec<u32>>()
        );
    }

    #[test]
    fn proprietary_raw_formats_error_with_dng_guidance() {
        let dummy = vec![0u8; 32];
        for (ext, kind) in [
            ("cr2", "CR2"),
            ("CR3", "CR3"),
            ("nef", "NEF"),
            ("arw", "ARW"),
        ] {
            let err = decode_raw(&dummy, Some(ext)).unwrap_err();
            assert!(err.contains(kind) && err.contains("DNG"), "{ext}: {err}");
            assert_eq!(proprietary_raw_kind(&dummy, Some(ext)), Some(kind));
        }
        // Header-based CR2.
        let mut cr2 = Vec::new();
        cr2.extend_from_slice(b"II*\0");
        cr2.extend_from_slice(&16u32.to_le_bytes());
        cr2.extend_from_slice(b"CR\x02\0");
        cr2.resize(32, 0);
        assert_eq!(proprietary_raw_kind(&cr2, None), Some("CR2"));
        let err = decode_raw(&cr2, None).unwrap_err();
        assert!(err.contains("CR2"), "{err}");
        // Header-based CR3.
        let mut cr3 = vec![0u8; 16];
        cr3[4..8].copy_from_slice(b"ftyp");
        cr3[8..12].copy_from_slice(b"crx ");
        assert_eq!(proprietary_raw_kind(&cr3, None), Some("CR3"));
        // Header-based NEF.
        let mut nef = Vec::new();
        nef.extend_from_slice(b"II*\0");
        nef.extend_from_slice(&8u32.to_le_bytes());
        nef.extend_from_slice(b"NIKON\0");
        nef.resize(32, 0);
        assert_eq!(proprietary_raw_kind(&nef, None), Some("NEF"));
        assert!(!looks_like_dng(&nef));
    }

    #[test]
    fn color_matrix_is_parsed_into_metadata() {
        let samples = vec![20000u16; 16];
        let opts = Opts {
            color_matrix1: true,
            ..Opts::default()
        };
        let bytes = build_dng(4, 4, (2, 2), &RGGB, &samples, &opts);
        let developed = decode_dng_detailed(&bytes).expect("matrix");
        assert_eq!(
            developed.info.color_matrix1,
            Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0])
        );
        assert!(developed
            .info
            .warnings
            .iter()
            .any(|w| w.contains("not applied")));
    }
    #[test]
    fn nondefault_sample_format_row_interleave_and_subtile_rejected() {
        let samples = gradient(8, 4);
        let opts = Opts {
            sample_format: Some(3),
            ..Opts::default()
        };
        let bytes = build_dng(8, 4, (2, 2), &RGGB, &samples, &opts);
        let err = decode_dng(&bytes).unwrap_err();
        assert!(err.contains("SampleFormat"), "{err}");

        let opts = Opts {
            row_interleave: Some(2),
            ..Opts::default()
        };
        let bytes = build_dng(8, 4, (2, 2), &RGGB, &samples, &opts);
        let err = decode_dng(&bytes).unwrap_err();
        assert!(err.contains("RowInterleaveFactor"), "{err}");

        let opts = Opts {
            layout: Layout::Tiles {
                tile_w: 4,
                tile_h: 4,
            },
            sub_tile_block: Some([2, 2]),
            ..Opts::default()
        };
        let bytes = build_dng(8, 4, (2, 2), &RGGB, &samples, &opts);
        let err = decode_dng(&bytes).unwrap_err();
        assert!(err.contains("SubTileBlockSize"), "{err}");
    }

    #[test]
    fn truncated_zlib_trailer_rejected_and_raw_cinfo8_fallback_accepted() {
        use std::io::Write as _;
        let payload: Vec<u8> = (0u8..=40).collect();
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&payload).expect("encode");
        let stream = encoder.finish().expect("finish");
        assert_eq!(
            super::inflate::inflate_zlib(&stream, payload.len(), "test"),
            Ok(payload.clone())
        );
        // Full payload but a partial Adler-32 trailer must not import.
        let truncated = &stream[..stream.len() - 2];
        assert!(
            super::inflate::inflate_zlib(truncated, payload.len(), "test").is_err(),
            "missing part of the Adler-32 trailer must error"
        );

        // Raw stored block whose first bytes (0x88 0x1c) pass the low-nibble
        // and %31 zlib checks but carry CINFO=8: not a zlib header, so the
        // raw fallback must decode it.
        let raw_payload: Vec<u8> = (0u8..28).collect();
        let mut raw = vec![0x88, 0x1C, 0x00, 0xE3, 0xFF];
        raw.extend_from_slice(&raw_payload);
        raw.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
        assert_eq!(
            super::inflate::inflate_zlib(&raw, raw_payload.len(), "test"),
            Ok(raw_payload)
        );
    }

    #[test]
    fn ljpeg_point_transform_predictor7_roundtrip() {
        // Output samples are multiples of 2^2, coded at precision 8-2=6.
        let samples: Vec<u16> = (0..16u16).map(|i| (i % 4) * 40 + (i / 4) * 16).collect();
        let stream = super::ljpeg::test_encoder::encode_point_transform(&samples, 4, 8, 7, 0, 2);
        let decoded = super::ljpeg::decode_lossless_jpeg(&stream, samples.len(), 8, "test", false)
            .expect("point-transform stream");
        assert_eq!(
            decoded,
            samples.iter().map(|&v| v as u32).collect::<Vec<u32>>()
        );
        // SOF precision is the output width: a 16-bit DNG must reject it.
        assert!(
            super::ljpeg::decode_lossless_jpeg(&stream, samples.len(), 16, "test", false).is_err()
        );
    }

    #[test]
    fn ljpeg_missing_eoi_or_extra_sos_rejected() {
        let samples: Vec<u16> = vec![0, 40, 90, 200, 30, 60, 120, 255];
        let stream = super::ljpeg::test_encoder::encode(&samples, 4, 8, 1, 0);
        assert!(
            super::ljpeg::decode_lossless_jpeg(&stream, samples.len(), 8, "test", false).is_ok()
        );
        let no_eoi = &stream[..stream.len() - 2];
        assert!(
            super::ljpeg::decode_lossless_jpeg(no_eoi, samples.len(), 8, "test", false).is_err(),
            "scan ending at EOF without EOI must error"
        );
        let mut extra_sos = no_eoi.to_vec();
        extra_sos.extend_from_slice(&[0xFF, 0xDA]);
        assert!(
            super::ljpeg::decode_lossless_jpeg(&extra_sos, samples.len(), 8, "test", false)
                .is_err(),
            "scan terminated by a second SOS must error"
        );
    }

    #[test]
    fn legacy_and_modern_cat16_dngs_decode() {
        // Gradient starts at sample 0, so the first forced predictor-1
        // difference is -32768: category 16, the one value whose modern
        // T.81 encoding carries no magnitude bits.
        let samples = gradient(8, 4);
        let plain = build_dng(8, 4, (2, 2), &RGGB, &samples, &Opts::default());
        let plain_pixels = decode_dng(&plain).expect("plain").pixels;

        let modern_opts = Opts {
            compression: 7,
            predictor: 1,
            ..Opts::default()
        };
        let modern = build_dng(8, 4, (2, 2), &RGGB, &samples, &modern_opts);
        assert_eq!(
            decode_dng(&modern).expect("modern cat16").pixels,
            plain_pixels,
            "modern (no-bits) category 16"
        );

        let legacy_opts = Opts {
            compression: 7,
            predictor: 1,
            dng_backward: Some([1, 0, 0, 0]),
            legacy_ljpeg_cat16: true,
            ..Opts::default()
        };
        let legacy = build_dng(8, 4, (2, 2), &RGGB, &samples, &legacy_opts);
        assert_eq!(
            decode_dng(&legacy).expect("legacy cat16").pixels,
            plain_pixels,
            "pre-1.1 DNGBackwardVersion selects stored magnitude bits"
        );
    }
}
