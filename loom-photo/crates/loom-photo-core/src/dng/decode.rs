//! Strip/tile sample decoding (uncompressed, Deflate, lossless JPEG).

use super::{compression_name, inflate, ljpeg};

pub(super) fn decode_sample_bytes(
    data: &[u8],
    little: bool,
    offset: usize,
    count: usize,
    bits: u32,
    out: &mut Vec<u32>,
    ctx: &str,
) -> Result<(), String> {
    if bits == 8 {
        let slice = data
            .get(offset..)
            .and_then(|rest| rest.get(..count))
            .ok_or_else(|| format!("truncated raw sample data ({ctx})"))?;
        out.extend(slice.iter().map(|&b| b as u32));
    } else {
        let need = count.checked_mul(2).ok_or("sample count overflow")?;
        let slice = data
            .get(offset..)
            .and_then(|rest| rest.get(..need))
            .ok_or_else(|| format!("truncated raw sample data ({ctx})"))?;
        for i in 0..count {
            let v = if little {
                u16::from_le_bytes([slice[i * 2], slice[i * 2 + 1]])
            } else {
                u16::from_be_bytes([slice[i * 2], slice[i * 2 + 1]])
            };
            out.push(v as u32);
        }
    }
    Ok(())
}

/// Decodes one strip/tile chunk of `want` samples at `bits` per sample.
/// `count` is the on-disk byte count (compressed size for Compression 7/8).
/// `row_samples` is the sample stride of one row inside the chunk (image or
/// tile width times SamplesPerPixel), used only for Deflate Predictor=2.
#[allow(clippy::too_many_arguments)]
pub(super) fn decode_chunk(
    data: &[u8],
    little: bool,
    offset: usize,
    count: usize,
    want: usize,
    bits: u32,
    compression: u32,
    predictor: u32,
    row_samples: usize,
    spp: u32,
    ctx: &str,
    legacy_cat16: bool,
) -> Result<Vec<u32>, String> {
    match compression {
        1 => {
            if count.saturating_mul(8) < want.saturating_mul(bits as usize) {
                return Err(format!(
                    "{ctx} declares {count} bytes but {want} samples are needed"
                ));
            }
            let mut out = Vec::with_capacity(want);
            decode_sample_bytes(data, little, offset, want, bits, &mut out, ctx)?;
            Ok(out)
        }
        8 | 32946 => {
            let slice = data
                .get(offset..)
            .and_then(|rest| rest.get(..count))
                .ok_or_else(|| format!("truncated compressed sample data ({ctx})"))?;
            let want_bytes = want
                .checked_mul((bits / 8) as usize)
                .ok_or("sample byte count overflow")?;
            let raw = inflate::inflate_zlib(slice, want_bytes, ctx)?;
            let mut out = Vec::with_capacity(want);
            if bits == 8 {
                out.extend(raw.iter().map(|&b| b as u32));
            } else {
                for pair in raw.as_chunks::<2>().0.iter() {
                    out.push(if little {
                        u16::from_le_bytes([pair[0], pair[1]]) as u32
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]]) as u32
                    });
                }
            }
            if predictor == 2 {
                inflate::undo_horizontal_predictor(
                    &mut out,
                    row_samples,
                    spp as usize,
                    bits,
                );
            }
            Ok(out)
        }
        7 => {
            let slice = data
                .get(offset..)
            .and_then(|rest| rest.get(..count))
                .ok_or_else(|| format!("truncated compressed sample data ({ctx})"))?;
            ljpeg::decode_lossless_jpeg(slice, want, bits, ctx, legacy_cat16)
        }
        _ => Err(format!(
            "unsupported DNG compression {compression} ({}); subset supports uncompressed (1), lossless JPEG (7), and Deflate (8) only",
            compression_name(compression)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_offsets_and_counts_error_instead_of_overflowing() {
        let data = [0u8; 8];
        let mut out = Vec::new();
        // offset + count would wrap; the slice lookups must refuse, not panic.
        assert!(decode_sample_bytes(&data, true, usize::MAX, 4, 8, &mut out, "t").is_err());
        assert!(decode_sample_bytes(&data, true, 0, usize::MAX, 16, &mut out, "t").is_err());
        assert!(
            decode_sample_bytes(&data, false, 2, usize::MAX / 2 + 1, 16, &mut out, "t").is_err()
        );
        assert!(decode_chunk(&data, true, usize::MAX, 4, 2, 16, 1, 1, 2, 1, "t", false).is_err());
        assert!(decode_chunk(&data, true, 7, 4, 2, 16, 1, 1, 2, 1, "t", false).is_err());
        assert!(decode_chunk(&data, true, usize::MAX, 4, 2, 8, 8, 1, 2, 1, "t", false).is_err());
        assert!(decode_chunk(&data, true, 0, usize::MAX, 2, 8, 7, 1, 2, 1, "t", false).is_err());
        assert!(out.is_empty());
    }
}
