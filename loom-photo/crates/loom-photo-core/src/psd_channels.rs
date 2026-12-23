//! Shared PSD/PSB channel decoding: PackBits rows and 8/16-bit plane
//! conversion for layer channels and the merged image-data section.
//!
//! PackBits itself is byte-oriented (Adobe's spec: each scanline is
//! compressed separately with the TIFF/Macintosh PackBits algorithm): a
//! row expands to `width * bytes_per_sample` bytes, which are then read
//! as big-endian samples — one byte per sample at depth 8, two at
//! depth 16. Depth-16 samples are downconverted to the core model's
//! 8-bit samples with round-to-nearest scaling by 257
//! (`65535 == 255 * 257`, so `round(v / 257)` is exact scaling to
//! `[0, 255]`): `0 -> 0`, `32768 -> 128`, `65535 -> 255`.

use crate::MAX_REFERENCE_PIXELS;

/// Geometry and sample width of one channel plane.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlaneSpec {
    pub width: usize,
    pub height: usize,
    /// Bytes per sample: 1 at depth 8, 2 at depth 16.
    pub bytes_per_sample: usize,
    /// RLE row-count width in bytes: 2 for PSD, 4 for PSB.
    pub rle_count_bytes: usize,
}

impl PlaneSpec {
    pub(crate) fn pixels(&self) -> Result<usize, String> {
        let pixels = self
            .width
            .checked_mul(self.height)
            .ok_or_else(|| "PSD channel size overflow".to_string())?;
        // Backstop for every plane caller (merged, layer, mask, extra):
        // no single plane may exceed the reference pixel limit.
        if pixels > MAX_REFERENCE_PIXELS {
            return Err(format!(
                "PSD channel has {pixels} pixels; limit is {MAX_REFERENCE_PIXELS}"
            ));
        }
        Ok(pixels)
    }
}

/// Downconverts one 16-bit sample to 8-bit by round-to-nearest
/// (`(v + 128) / 257`), i.e. `round(v * 255 / 65535)`.
pub(crate) fn downconvert_16_to_8(v: u16) -> u8 {
    ((u32::from(v) + 128) / 257) as u8
}

/// Decodes one PackBits row into `out` (exactly `out.len()` bytes).
/// Returns the number of source bytes consumed.
pub(crate) fn packbits_row(src: &[u8], out: &mut [u8], ctx: &str) -> Result<usize, String> {
    let mut consumed = 0usize;
    let mut filled = 0usize;
    while filled < out.len() {
        let Some(&header) = src.get(consumed) else {
            return Err(format!(
                "truncated PackBits data in {ctx} at byte {filled}/{}",
                out.len()
            ));
        };
        consumed += 1;
        if header <= 127 {
            let count = header as usize + 1;
            if filled + count > out.len() || consumed + count > src.len() {
                return Err(format!("PackBits literal overruns row in {ctx}"));
            }
            out[filled..filled + count].copy_from_slice(&src[consumed..consumed + count]);
            filled += count;
            consumed += count;
        } else if header == 128 {
            // No-op.
        } else {
            let count = 257 - header as usize;
            let Some(&value) = src.get(consumed) else {
                return Err(format!("truncated PackBits run in {ctx}"));
            };
            consumed += 1;
            if filled + count > out.len() {
                return Err(format!("PackBits run overruns row in {ctx}"));
            }
            out[filled..filled + count].fill(value);
            filled += count;
        }
    }
    Ok(consumed)
}

fn store_samples(dst: &mut [u8], src: &[u8], bps: usize) {
    if bps == 1 {
        dst.copy_from_slice(src);
    } else {
        for (out, pair) in dst.iter_mut().zip(src.chunks_exact(2)) {
            *out = downconvert_16_to_8(u16::from_be_bytes([pair[0], pair[1]]));
        }
    }
}

fn read_counts(
    data: &[u8],
    rows: usize,
    count_bytes: usize,
    ctx: &str,
) -> Result<Vec<usize>, String> {
    let need = rows
        .checked_mul(count_bytes)
        .ok_or_else(|| format!("PSD {ctx} RLE row-count size overflow"))?;
    if data.len() < need {
        return Err(format!(
            "truncated PSD: need {need} bytes for {ctx} RLE row counts, {} remain",
            data.len()
        ));
    }
    Ok(data[..need]
        .chunks_exact(count_bytes)
        .map(|chunk| {
            if count_bytes == 4 {
                u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize
            } else {
                usize::from(u16::from_be_bytes([chunk[0], chunk[1]]))
            }
        })
        .collect())
}

/// Decodes RLE rows (`counts` are encoded row lengths) from `src` into
/// one 8-bit plane, returning `(plane, bytes_consumed)`. With
/// `strict_rows` a zero-length row for a non-empty width is an error
/// (layer channels); the merged section historically tolerates it as
/// a zero row.
fn decode_rle_plane(
    counts: &[usize],
    src: &[u8],
    spec: &PlaneSpec,
    ctx: &str,
    strict_rows: bool,
) -> Result<(Vec<u8>, usize), String> {
    let pixels = spec.pixels()?;
    let mut plane = vec![0u8; pixels];
    if spec.width == 0 || spec.height == 0 {
        return Ok((plane, 0));
    }
    let row_bytes = spec
        .width
        .checked_mul(spec.bytes_per_sample)
        .ok_or_else(|| "PSD channel size overflow".to_string())?;
    let mut row_buf = vec![0u8; row_bytes];
    let mut offset = 0usize;
    for (dst_row, &row_len) in plane.chunks_mut(spec.width).zip(counts.iter()) {
        if row_len == 0 {
            if strict_rows {
                return Err(format!("PackBits row of {ctx} has length 0"));
            }
            continue;
        }
        let end = offset
            .checked_add(row_len)
            .ok_or_else(|| format!("PackBits row of {ctx} overruns channel data"))?;
        let Some(seg) = src.get(offset..end) else {
            return Err(format!("PackBits row of {ctx} overruns channel data"));
        };
        packbits_row(seg, &mut row_buf, ctx)?;
        store_samples(dst_row, &row_buf, spec.bytes_per_sample);
        offset += row_len;
    }
    Ok((plane, offset))
}

fn unsupported_compression(compression: u16, ctx: &str) -> String {
    match compression {
        2 | 3 => format!(
            "unsupported PSD channel compression {compression} in {ctx} (ZIP); subset supports raw and PackBits"
        ),
        other => format!("unknown PSD channel compression {other} in {ctx}"),
    }
}

/// Decodes one channel plane from `data`, the bytes after its 2-byte
/// compression field.
pub(crate) fn decode_plane(
    data: &[u8],
    compression: u16,
    spec: &PlaneSpec,
    ctx: &str,
) -> Result<Vec<u8>, String> {
    let pixels = spec.pixels()?;
    match compression {
        0 => {
            let need = pixels
                .checked_mul(spec.bytes_per_sample)
                .ok_or("PSD channel size overflow")?;
            if data.len() < need {
                return Err(format!("truncated raw PSD channel {ctx}"));
            }
            let mut plane = vec![0u8; pixels];
            store_samples(&mut plane, &data[..need], spec.bytes_per_sample);
            Ok(plane)
        }
        1 => {
            let counts = read_counts(data, spec.height, spec.rle_count_bytes, ctx)?;
            let (plane, _) = decode_rle_plane(
                &counts,
                &data[spec.height * spec.rle_count_bytes..],
                spec,
                ctx,
                true,
            )?;
            Ok(plane)
        }
        other => Err(unsupported_compression(other, ctx)),
    }
}

/// Decodes `channels` sequential planes (merged image data) from
/// `data`, the bytes after the 2-byte compression field.
pub(crate) fn decode_planes(
    data: &[u8],
    compression: u16,
    spec: &PlaneSpec,
    channels: usize,
    ctx: &str,
) -> Result<Vec<Vec<u8>>, String> {
    let pixels = spec.pixels()?;
    match compression {
        0 => {
            let plane_bytes = pixels
                .checked_mul(spec.bytes_per_sample)
                .ok_or("merged size overflow")?;
            let need = plane_bytes
                .checked_mul(channels)
                .ok_or("merged size overflow")?;
            if data.len() < need {
                return Err("truncated PSD merged image data".into());
            }
            let mut planes = Vec::with_capacity(channels);
            let mut rest = &data[..need];
            for _ in 0..channels {
                let (chunk, tail) = rest.split_at(plane_bytes);
                let mut plane = vec![0u8; pixels];
                store_samples(&mut plane, chunk, spec.bytes_per_sample);
                planes.push(plane);
                rest = tail;
            }
            Ok(planes)
        }
        1 => {
            let total_rows = spec
                .height
                .checked_mul(channels)
                .ok_or("merged size overflow")?;
            let counts = read_counts(data, total_rows, spec.rle_count_bytes, ctx)?;
            let mut src = &data[total_rows * spec.rle_count_bytes..];
            let mut planes = Vec::with_capacity(channels);
            for counts_chunk in counts.chunks(spec.height) {
                let (plane, consumed) = decode_rle_plane(counts_chunk, src, spec, ctx, false)?;
                src = &src[consumed..];
                planes.push(plane);
            }
            Ok(planes)
        }
        other => Err(unsupported_compression(other, ctx)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(width: usize, height: usize, bps: usize) -> PlaneSpec {
        PlaneSpec {
            width,
            height,
            bytes_per_sample: bps,
            rle_count_bytes: 2,
        }
    }

    #[test]
    fn downconvert_16_exact_values() {
        assert_eq!(downconvert_16_to_8(0), 0);
        assert_eq!(downconvert_16_to_8(65535), 255);
        assert_eq!(downconvert_16_to_8(32768), 128);
        // Rounding boundaries of round(v / 257): 128 rounds down, 129 up.
        assert_eq!(downconvert_16_to_8(128), 0);
        assert_eq!(downconvert_16_to_8(129), 1);
        assert_eq!(downconvert_16_to_8(257), 1);
        assert_eq!(downconvert_16_to_8(0x8080), 128);
        assert_eq!(downconvert_16_to_8(0xFF00), 254);
    }

    #[test]
    fn sixteen_bit_raw_plane_downconverts() {
        // Big-endian samples: 0, 65535, 32768, 129.
        let data: Vec<u8> = [0u16, 65535, 32768, 129]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let plane = decode_plane(&data, 0, &spec(4, 1, 2), "test raw16").expect("raw16");
        assert_eq!(plane, [0, 255, 128, 1]);
    }

    #[test]
    fn sixteen_bit_rle_plane_repeat_and_literal() {
        // Row 1: one repeat run of 4 bytes 0x80 -> samples 0x8080, 0x8080.
        // Row 2: literal run of 4 bytes -> samples 0x0000, 0xFFFF.
        let mut data = vec![0u8, 2, 0, 5]; // u16 row counts for PSD
        data.extend_from_slice(&[0xFD, 0x80]); // repeat 4x 0x80
        data.extend_from_slice(&[3, 0x00, 0x00, 0xFF, 0xFF]); // literal 4 bytes
        let plane = decode_plane(&data, 1, &spec(2, 2, 2), "test rle16").expect("rle16");
        assert_eq!(plane, [128, 128, 0, 255]);
    }

    #[test]
    fn eight_bit_rle_plane_unchanged() {
        let mut data = vec![0u8, 2]; // one row, 2 encoded bytes
        data.extend_from_slice(&[0xFE, 9]); // repeat 9 three times
        let plane = decode_plane(&data, 1, &spec(3, 1, 1), "test rle8").expect("rle8");
        assert_eq!(plane, [9, 9, 9]);
    }

    #[test]
    fn zip_and_unknown_compression_error() {
        let err = decode_plane(&[0, 0, 0], 2, &spec(1, 1, 1), "test zip").unwrap_err();
        assert!(err.contains("ZIP"), "{err}");
        let err = decode_plane(&[0], 9, &spec(1, 1, 1), "test bad").unwrap_err();
        assert!(err.contains("unknown"), "{err}");
    }
}

pub(crate) fn check_pixel_count(w: i64, h: i64, ctx: &str) -> Result<usize, String> {
    if w < 0 || h < 0 {
        return Err(format!("PSD {ctx} has a negative size ({w}x{h})"));
    }
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| format!("PSD {ctx} size overflow"))?;
    if pixels > MAX_REFERENCE_PIXELS {
        return Err(format!(
            "PSD {ctx} has {pixels} pixels; limit is {MAX_REFERENCE_PIXELS}"
        ));
    }
    Ok(pixels)
}

/// Most decoded plane pixels one document may hold across all layers and
/// masks: two full-size RGBA layers. The per-plane limit alone lets a small
/// file ask for gigabytes.
const MAX_TOTAL_PLANE_PIXELS: usize = 8 * MAX_REFERENCE_PIXELS;

/// Adds a plane to the document's running total.
pub(crate) fn budget_plane(total: &mut usize, width: usize, height: usize) -> Result<(), String> {
    *total = total.saturating_add(width.saturating_mul(height));
    if *total > MAX_TOTAL_PLANE_PIXELS {
        return Err(format!(
            "PSD layers hold more than {MAX_TOTAL_PLANE_PIXELS} channel pixels in total"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn planes_are_budgeted_across_the_whole_document() {
        let mut total = 0;
        for _ in 0..8 {
            budget_plane(&mut total, 10_000, 10_000).unwrap();
        }
        assert!(budget_plane(&mut total, 1, 1).is_err());
    }
}
