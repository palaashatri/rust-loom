//! TIFF/DNG Deflate (Compression=8 Adobe Deflate, 32946 Deflate): each
//! strip/tile is an independent zlib stream. Pure-Rust inflate via `flate2`.

use std::io::Read;

/// Inflates one zlib stream, requiring exactly `expected` output bytes.
/// A raw-DEFLATE fallback tolerates writers that omitted the zlib wrapper.
pub(super) fn inflate_zlib(data: &[u8], expected: usize, ctx: &str) -> Result<Vec<u8>, String> {
    let limit = (expected as u64).saturating_add(1);
    let try_decode = |raw: bool| -> Result<Vec<u8>, String> {
        let decoder: Box<dyn Read> = if raw {
            Box::new(flate2::read::DeflateDecoder::new(data))
        } else {
            Box::new(flate2::read::ZlibDecoder::new(data))
        };
        let mut out = Vec::with_capacity(expected.min(1 << 20));
        decoder
            .take(limit)
            .read_to_end(&mut out)
            .map_err(|e| format!("corrupt deflate stream ({ctx}): {e}"))?;
        if out.len() != expected {
            return Err(format!(
                "deflate stream ({ctx}) produced {} bytes, expected {expected}",
                out.len()
            ));
        }
        Ok(out)
    };
    match try_decode(false) {
        Ok(out) => Ok(out),
        Err(zlib_err) => {
            // Raw-DEFLATE fallback only for streams without a zlib header;
            // data that does carry one must pass zlib integrity checks.
            let has_zlib_header = data.len() >= 2
                && data[0] & 0x0F == 8
                && (u16::from(data[0]) << 8 | u16::from(data[1])) % 31 == 0;
            if has_zlib_header {
                Err(zlib_err)
            } else {
                try_decode(true).map_err(|_| zlib_err)
            }
        }
    }
}

/// Undoes TIFF Predictor=2 (horizontal differencing) in place: every sample
/// after the first in a row gains the previous sample of the same component,
/// modulo 2^bits. `row_samples` counts samples per row including components;
/// `step` is SamplesPerPixel, so each component differences against the same
/// component of the previous pixel in the row.
pub(super) fn undo_horizontal_predictor(
    samples: &mut [u32],
    row_samples: usize,
    step: usize,
    bits: u32,
) {
    if row_samples == 0 || step == 0 || samples.len() < row_samples {
        return;
    }
    let mask: u32 = if bits >= 32 {
        u32::MAX
    } else {
        ((1u64 << bits) - 1) as u32
    };
    for row in samples.chunks_exact_mut(row_samples) {
        for i in step..row.len() {
            row[i] = row[i].wrapping_add(row[i - step]) & mask;
        }
    }
}
