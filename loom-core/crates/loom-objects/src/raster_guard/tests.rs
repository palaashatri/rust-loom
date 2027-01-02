use super::*;
use std::io::Cursor;

const ANY_FORMAT: &[ImageFormat] = &[];
const PNG_ONLY: &[ImageFormat] = &[ImageFormat::Png];
const MIB: u64 = 1024 * 1024;

fn limits(max_encoded_bytes: Option<u64>, max_pixels: u64) -> RasterLimits {
    RasterLimits {
        max_encoded_bytes,
        max_pixels,
        max_alloc_bytes: 128 * MIB,
        formats: ANY_FORMAT,
    }
}

fn solid_png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([12, 34, 56, 255]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("png encodes");
    bytes
}

fn solid_jpeg(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb([12, 34, 56]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Jpeg)
        .expect("jpeg encodes");
    bytes
}

/// A PNG whose header declares `width` x `height` RGBA, followed by a valid
/// but empty image stream. The pixels are never present, so the test stays cheap.
fn png_declaring(width: u32, height: u32) -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    // 8-bit RGBA, deflate, adaptive filtering, no interlace.
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    // A zlib stream holding one final stored block of zero bytes.
    let empty_stream = [
        0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01,
    ];
    let chunks: [(&[u8; 4], &[u8]); 3] =
        [(b"IHDR", &ihdr), (b"IDAT", &empty_stream), (b"IEND", &[])];
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in chunks {
        bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        bytes.extend_from_slice(&body);
        bytes.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    bytes
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
fn malformed_header_is_refused_without_decoding() {
    let open = limits(None, 36_000_000);
    // A PNG signature followed by a truncated IHDR: the format is recognised,
    // but its header cannot be read.
    let truncated = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIH".to_vec();
    assert!(matches!(
        check_header(Cursor::new(&truncated), &open),
        Err(RasterRefusal::MalformedHeader(_))
    ));
    assert!(matches!(
        decode_checked(Cursor::new(&truncated), &open),
        Err(RasterRefusal::MalformedHeader(_))
    ));
    // Bytes that are not a raster at all.
    assert_eq!(
        check_header(Cursor::new(b"not an image".to_vec()), &open),
        Err(RasterRefusal::UnsupportedFormat)
    );
    // Nothing at all.
    assert_eq!(
        check_header(Cursor::new(Vec::new()), &open),
        Err(RasterRefusal::Empty)
    );
}

#[test]
fn too_many_bytes_is_refused_and_the_cap_is_inclusive() {
    let bytes = solid_png(16, 16);
    let len = bytes.len() as u64;
    assert_eq!(
        check_header(Cursor::new(&bytes), &limits(Some(len - 1), 1_000_000)),
        Err(RasterRefusal::TooManyBytes {
            bytes: len,
            max: len - 1,
        })
    );
    let header = check_header(Cursor::new(&bytes), &limits(Some(len), 1_000_000))
        .expect("a picture exactly at the byte cap is accepted");
    assert_eq!((header.width, header.height), (16, 16));
    assert_eq!(header.format, ImageFormat::Png);
}

#[test]
fn too_large_dimensions_are_refused_from_the_header() {
    // 7000 x 7000 is 49 million pixels, above a 36 million pixel cap. Only the
    // header exists, so a refusal here proves nothing was decoded.
    let header = png_declaring(7000, 7000);
    assert_eq!(
        check_header(Cursor::new(&header), &limits(None, 36_000_000)),
        Err(RasterRefusal::TooManyPixels {
            width: 7000,
            height: 7000,
            max_pixels: 36_000_000,
        })
    );
}

#[test]
fn decompression_bomb_header_is_refused_before_any_pixels_are_allocated() {
    // Declares 50,000 x 50,000 (2.5 billion pixels, about 10 GB decoded) with no
    // pixel data behind it.
    let bomb = png_declaring(50_000, 50_000);
    let open = limits(None, 36_000_000);
    assert!(matches!(
        check_header(Cursor::new(&bomb), &open),
        Err(RasterRefusal::TooManyPixels { .. })
    ));
    // The decode entry point refuses at the same point, not as a decoder error.
    assert!(matches!(
        decode_checked(Cursor::new(&bomb), &open),
        Err(RasterRefusal::TooManyPixels { .. })
    ));
}

#[test]
fn decoder_allocation_ceiling_stops_a_real_picture() {
    // A real 300 x 300 RGBA picture is within the pixel cap, but a 1 KiB
    // allocation ceiling cannot hold its pixels, so decoding must fail.
    let bytes = solid_png(300, 300);
    let tight = RasterLimits {
        max_encoded_bytes: None,
        max_pixels: 1_000_000,
        max_alloc_bytes: 1024,
        formats: ANY_FORMAT,
    };
    assert!(check_header(Cursor::new(&bytes), &tight).is_ok());
    assert!(matches!(
        decode_checked(Cursor::new(&bytes), &tight),
        Err(RasterRefusal::DecodeFailed(_))
    ));
}

#[test]
fn accepted_formats_are_enforced() {
    let jpeg = solid_jpeg(8, 8);
    let png_only = RasterLimits {
        formats: PNG_ONLY,
        ..limits(None, 1_000_000)
    };
    assert_eq!(
        check_header(Cursor::new(&jpeg), &png_only),
        Err(RasterRefusal::UnsupportedFormat)
    );
    let either = limits(None, 1_000_000);
    assert_eq!(
        check_header(Cursor::new(&jpeg), &either).map(|header| header.format),
        Ok(ImageFormat::Jpeg)
    );
}

#[test]
fn legitimate_large_picture_is_accepted_at_the_pixel_cap_and_decodes() {
    // 2000 x 2000 is exactly 4 million pixels: accepted at a 4 million cap.
    let bytes = solid_png(2000, 2000);
    let cap = limits(None, 4_000_000);
    let header = check_header(Cursor::new(&bytes), &cap).expect("exactly at the cap");
    assert_eq!((header.width, header.height), (2000, 2000));
    let decoded = decode_checked(Cursor::new(&bytes), &cap).expect("decodes under the cap");
    assert_eq!((decoded.width(), decoded.height()), (2000, 2000));
    // One pixel over the same cap is refused.
    assert!(matches!(
        check_header(Cursor::new(&solid_png(2001, 2000)), &cap),
        Err(RasterRefusal::TooManyPixels { .. })
    ));
}

#[test]
fn borrowed_source_is_left_usable_after_a_check() {
    let bytes = solid_png(4, 4);
    let mut source = Cursor::new(&bytes);
    check_header(&mut source, &limits(None, 100)).expect("header passes");
    // The same cursor can still be decoded, because the check only read the header.
    assert!(decode_checked(&mut source, &limits(None, 100)).is_ok());
}

#[test]
fn every_truncation_of_a_valid_header_is_refused_without_a_panic() {
    // The PNG signature (8) plus IHDR (length, type, 13 data bytes, CRC) is 33
    // bytes; width and height sit at offsets 16..24. Any cut before the two
    // dimensions exist must be refused, never read as a picture.
    let bytes = solid_png(2, 2);
    let open = limits(None, 36_000_000);
    for cut in 0..24 {
        assert!(
            check_header(Cursor::new(&bytes[..cut]), &open).is_err(),
            "a header cut at {cut} bytes must be refused"
        );
        assert!(
            decode_checked(Cursor::new(&bytes[..cut]), &open).is_err(),
            "a header cut at {cut} bytes must not decode"
        );
    }
}

#[test]
fn a_header_declaring_the_largest_dimensions_is_refused_without_overflow() {
    // u32::MAX x u32::MAX is about 1.8e19 pixels; the product must not wrap.
    // The decoder's own header limit may refuse this before the pixel cap is
    // reached. Either refusal happens from the header, with nothing allocated.
    let header = png_declaring(u32::MAX, u32::MAX);
    assert!(matches!(
        check_header(Cursor::new(&header), &limits(None, 36_000_000)),
        Err(RasterRefusal::TooManyPixels { .. } | RasterRefusal::MalformedHeader(_))
    ));
}

#[test]
fn read_bounded_accepts_a_source_exactly_at_the_cap() {
    let bytes = vec![7u8; 10];
    assert_eq!(
        read_bounded(Cursor::new(&bytes), Some(10)),
        Ok(bytes.clone())
    );
    assert_eq!(read_bounded(Cursor::new(&bytes), None), Ok(bytes));
}

#[test]
fn read_bounded_refuses_an_endless_source_after_one_byte_over_the_cap() {
    // `repeat` never ends. Refusal proves that reading stopped at the cap
    // instead of loading the whole source first.
    assert_eq!(
        read_bounded(std::io::repeat(7), Some(10)),
        Err(RasterRefusal::TooManyBytes { bytes: 11, max: 10 })
    );
}

#[test]
fn read_bounded_reports_a_failing_source_as_unreadable() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk gone"))
        }
    }
    assert!(matches!(
        read_bounded(Broken, Some(10)),
        Err(RasterRefusal::Unreadable(message)) if message.contains("disk gone")
    ));
}
