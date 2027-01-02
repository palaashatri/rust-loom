//! Bounded header checks and decoding for untrusted raster images.
//!
//! Every embedded picture an office app reads from a document or a file goes
//! through this module. The header is read first, and the picture is refused
//! when it is empty, too large in bytes or pixels, in a format the caller does
//! not accept, or malformed. Only an accepted picture is decoded, and the
//! decoder runs under an allocation ceiling. Nothing here knows about a
//! particular application: each caller supplies its own [`RasterLimits`] and
//! words its own error messages from [`RasterRefusal`].

use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use std::io::{BufRead, Read, Seek, SeekFrom};

/// Limits one application applies to a raster it did not produce itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RasterLimits {
    /// Largest accepted encoded length in bytes, or `None` for no byte cap.
    pub max_encoded_bytes: Option<u64>,
    /// Largest accepted `width * height`, in pixels.
    pub max_pixels: u64,
    /// Ceiling for the decoder's allocations, in bytes.
    pub max_alloc_bytes: u64,
    /// Formats the caller accepts. An empty slice accepts every format this
    /// build decodes.
    pub formats: &'static [ImageFormat],
}

/// Why a raster was refused. Callers turn these into their own messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RasterRefusal {
    /// The source holds no bytes.
    Empty,
    /// The encoded picture is longer than `max_encoded_bytes`.
    TooManyBytes { bytes: u64, max: u64 },
    /// The source could not be read while its format was being guessed.
    Unreadable(String),
    /// The bytes are not a raster, or not a format the caller accepts.
    UnsupportedFormat,
    /// The format was recognised but its header could not be read.
    MalformedHeader(String),
    /// The header declares a zero width or height.
    NoPixels,
    /// The header declares more pixels than `max_pixels`.
    TooManyPixels {
        width: u32,
        height: u32,
        max_pixels: u64,
    },
    /// The picture passed its header checks but could not be decoded.
    DecodeFailed(String),
}

/// A raster whose header passed the limits. Only the header was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedHeader {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
}

/// Reads the header of `source` and checks it against `limits`. No pixel data
/// is decoded. The source is left at an unspecified position; pass `&mut`
/// to keep it.
pub fn check_header<R: BufRead + Seek>(
    mut source: R,
    limits: &RasterLimits,
) -> Result<CheckedHeader, RasterRefusal> {
    let length = source.seek(SeekFrom::End(0)).map_err(unreadable)?;
    source.rewind().map_err(unreadable)?;
    if length == 0 {
        return Err(RasterRefusal::Empty);
    }
    if let Some(max) = limits.max_encoded_bytes {
        if length > max {
            return Err(RasterRefusal::TooManyBytes { bytes: length, max });
        }
    }
    let reader = ImageReader::new(&mut source)
        .with_guessed_format()
        .map_err(unreadable)?;
    let format = reader.format().ok_or(RasterRefusal::UnsupportedFormat)?;
    if !limits.formats.is_empty() && !limits.formats.contains(&format) {
        return Err(RasterRefusal::UnsupportedFormat);
    }
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| RasterRefusal::MalformedHeader(error.to_string()))?;
    if width == 0 || height == 0 {
        return Err(RasterRefusal::NoPixels);
    }
    if u64::from(width) * u64::from(height) > limits.max_pixels {
        return Err(RasterRefusal::TooManyPixels {
            width,
            height,
            max_pixels: limits.max_pixels,
        });
    }
    Ok(CheckedHeader {
        format,
        width,
        height,
    })
}

/// Checks the header of `source` against `limits`, then decodes the picture
/// under `limits.max_alloc_bytes`. Nothing is allocated for pixels until the
/// header has passed.
pub fn decode_checked<R: BufRead + Seek>(
    mut source: R,
    limits: &RasterLimits,
) -> Result<DynamicImage, RasterRefusal> {
    check_header(&mut source, limits)?;
    source.rewind().map_err(unreadable)?;
    let mut reader = ImageReader::new(source)
        .with_guessed_format()
        .map_err(unreadable)?;
    let mut decode_limits = Limits::default();
    decode_limits.max_alloc = Some(limits.max_alloc_bytes);
    reader.limits(decode_limits);
    reader
        .decode()
        .map_err(|error| RasterRefusal::DecodeFailed(error.to_string()))
}

/// Reads `source` to its end, refusing it once it is longer than `max_bytes`.
/// At most `max_bytes + 1` bytes are read, so an oversized file or stream is
/// never loaded whole. `None` reads the whole source. On refusal, `bytes` is
/// the number read, which is `max_bytes + 1` and a lower bound on the length.
pub fn read_bounded<R: Read>(source: R, max_bytes: Option<u64>) -> Result<Vec<u8>, RasterRefusal> {
    let mut bytes = Vec::new();
    match max_bytes {
        Some(max) => {
            source
                .take(max.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(unreadable)?;
            let length = bytes.len() as u64;
            if length > max {
                return Err(RasterRefusal::TooManyBytes { bytes: length, max });
            }
        }
        None => {
            let mut source = source;
            source.read_to_end(&mut bytes).map_err(unreadable)?;
        }
    }
    Ok(bytes)
}

fn unreadable(error: std::io::Error) -> RasterRefusal {
    RasterRefusal::Unreadable(error.to_string())
}

#[cfg(test)]
mod tests;
