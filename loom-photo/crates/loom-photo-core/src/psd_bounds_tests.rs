//! Regression tests for the PSD layer-bounds, Lr16 seek and memory-budget
//! fallback paths. Kept beside `psd.rs`, which is at its source budget.

use super::*;
use crate::psd_fixture::{build_psd, build_psd_ex, rgb16_channels, solid_plane, FixtureLayer};

fn hollow_layer(rect: (i32, i32, i32, i32), ids: &[i16]) -> FixtureLayer {
    FixtureLayer {
        name: "L",
        rect,
        blend: *b"norm",
        opacity: 255,
        visible: true,
        channels: ids.iter().map(|&id| (id, Vec::new(), 0)).collect(),
        mask: None,
        clipping: 0,
    }
}

/// One 16-bit RGB layer whose layer info is `info` (PSD) or PSB-sized.
fn sixteen_bit_info(psb: bool) -> Vec<u8> {
    let layer = FixtureLayer {
        name: "Deep",
        rect: (0, 0, 2, 1),
        blend: *b"norm",
        opacity: 255,
        visible: true,
        channels: rgb16_channels(&[65535; 2], &[0; 2], &[32768; 2], &[65535; 2], 0),
        mask: None,
        clipping: 0,
    };
    build_psd_ex(2, 1, &[layer], None, None, 16, psb)
}

#[test]
fn psb_lr16_seek_skips_preceding_long_size_global_blocks() {
    let plain = sixteen_bit_info(true);
    let info_len = u64::from_be_bytes(plain[42..50].try_into().unwrap()) as usize;
    // A PSB LMsk global block carries an 8-byte size before the Lr16 block.
    let mut section = vec![0u8; 12];
    section.extend_from_slice(b"8BIMLMsk");
    section.extend_from_slice(&4u64.to_be_bytes());
    section.extend_from_slice(&[0; 4]);
    section.extend_from_slice(b"8BIMLr16");
    section.extend_from_slice(&(info_len as u64).to_be_bytes());
    section.extend_from_slice(&plain[50..50 + info_len]);
    let mut bytes = plain[..34].to_vec();
    bytes.extend_from_slice(&(section.len() as u64).to_be_bytes());
    bytes.extend_from_slice(&section);
    let decoded = decode_psd(&bytes).unwrap();
    assert_eq!(decoded.layers.len(), 1);
    let image = decoded.layers[0].image.as_ref().unwrap();
    assert_eq!(&image.pixels[..4], &[255, 0, 128, 255]);
}

#[test]
fn psb_wide_global_block_header_must_be_complete() {
    let plain = sixteen_bit_info(true);
    // Layer section: zero layer-info length (8 bytes), zero global mask length,
    // then an LMsk block whose wide length is cut off by the section end.
    let mut section = vec![0u8; 8 + 4];
    section.extend_from_slice(b"8BIMLMsk");
    section.extend_from_slice(&[0; 4]);
    let mut bytes = plain[..34].to_vec();
    bytes.extend_from_slice(&(section.len() as u64).to_be_bytes());
    bytes.extend_from_slice(&section);
    // A raw black merged image follows the section: compression, then RGB.
    bytes.extend_from_slice(&[0; 2 + 6]);
    assert!(decode_psd(&bytes).is_err());
}

#[test]
fn ordinary_layers_cannot_read_past_the_layer_info_block() {
    let plain = sixteen_bit_info(false);
    let info_len = u32::from_be_bytes(plain[38..42].try_into().unwrap());
    let section_len = u32::from_be_bytes(plain[34..38].try_into().unwrap()) as usize;
    let section_end = 38 + section_len;
    // The declared layer info is 8 bytes shorter than its records and channel
    // data, which still sit inside the layer and mask section.
    let mut bytes = plain[..34].to_vec();
    bytes.extend_from_slice(&plain[34..38]);
    bytes.extend_from_slice(&(info_len - 8).to_be_bytes());
    bytes.extend_from_slice(&plain[42..section_end]);
    bytes.extend_from_slice(&plain[section_end..]);
    assert!(decode_psd(&bytes).is_err());
}

#[test]
fn lr16_layers_cannot_read_past_their_block() {
    let plain = sixteen_bit_info(false);
    let info_len = u32::from_be_bytes(plain[38..42].try_into().unwrap()) as usize;
    // The block claims 8 bytes less than its records and channel data need.
    let mut bytes = plain[..34].to_vec();
    bytes.extend_from_slice(&(20 + info_len as u32).to_be_bytes());
    bytes.extend_from_slice(&[0; 8]);
    bytes.extend_from_slice(b"8BIMLr16");
    bytes.extend_from_slice(&(info_len as u32 - 8).to_be_bytes());
    bytes.extend_from_slice(&plain[42..42 + info_len]);
    assert!(decode_psd(&bytes).is_err());
}

#[test]
fn global_layer_mask_cannot_skip_past_the_section() {
    let plain = sixteen_bit_info(false);
    let mut bytes = plain[..34].to_vec();
    bytes.extend_from_slice(&8u32.to_be_bytes()); // section: two zero lengths
    bytes.extend_from_slice(&[0; 4]); // layer info length
    bytes.extend_from_slice(&1000u32.to_be_bytes()); // global mask length
    bytes.extend_from_slice(&[0; 2000]); // bytes after the section
    assert!(decode_psd(&bytes).is_err());
}

#[test]
fn layer_budget_failure_falls_back_to_the_merged_image() {
    // 135 layers of 2000x2000 need just over the 2 GiB layer budget.
    let layers: Vec<_> = (0..135)
        .map(|_| hollow_layer((0, 0, 2000, 2000), &[]))
        .collect();
    let planes = [10, 20, 30].map(|v| solid_plane(2000, 2000, v)).to_vec();
    let bytes = build_psd(2000, 2000, &layers, Some(([0; 4], 0)), Some(planes));
    let decoded = decode_psd(&bytes).unwrap();
    assert!(decoded.layers.is_empty());
    assert!(decoded.warnings.iter().any(|w| w == FLATTENED_WARNING));
    assert_eq!(decoded.merged.unwrap().pixels[..4], [10, 20, 30, 255]);
    // Without a merged image the budget error is still the answer.
    let bytes = build_psd(2000, 2000, &layers, None, None);
    assert!(decode_psd(&bytes).unwrap_err().contains("memory"));
}

/// A 1x1 8-bit RGB PSD whose single layer-info block is `info_body`
/// (layer count and records, plus any trailing bytes the records may read).
fn psd_with_layer_info(info_body: &[u8]) -> Vec<u8> {
    let mut section = Vec::new();
    section.extend_from_slice(&(info_body.len() as u32).to_be_bytes());
    section.extend_from_slice(info_body);
    section.extend_from_slice(&0u32.to_be_bytes()); // global layer mask: none
    let mut bytes = b"8BPS".to_vec();
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&[0; 6]);
    bytes.extend_from_slice(&3u16.to_be_bytes()); // header channels
    bytes.extend_from_slice(&1u32.to_be_bytes()); // height
    bytes.extend_from_slice(&1u32.to_be_bytes()); // width
    bytes.extend_from_slice(&8u16.to_be_bytes()); // depth
    bytes.extend_from_slice(&3u16.to_be_bytes()); // RGB
    bytes.extend_from_slice(&[0; 8]); // colour mode data and resources
    bytes.extend_from_slice(&(section.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&section);
    bytes.extend_from_slice(&[0, 0, 0, 0, 0]); // merged: raw, 1x1 RGB
    bytes
}

/// One layer record (no channels) with the given extra-data length field.
fn bare_layer_record(extra_len: u32) -> Vec<u8> {
    let mut rec = Vec::new();
    for v in [0i32, 0, 1, 1] {
        rec.extend_from_slice(&v.to_be_bytes()); // top, left, bottom, right
    }
    rec.extend_from_slice(&0u16.to_be_bytes()); // channel count
    rec.extend_from_slice(b"8BIMnorm");
    rec.extend_from_slice(&[255, 0, 0, 0]); // opacity, clipping, flags, filler
    rec.extend_from_slice(&extra_len.to_be_bytes());
    rec
}

#[test]
fn layer_extra_data_too_short_for_mask_length_is_an_error_not_a_panic() {
    // Extra-data length 0, but the record still carries a mask-length field
    // and a 20-byte mask block after it.
    let mut info = vec![0, 1];
    info.extend(bare_layer_record(0));
    info.extend_from_slice(&20u32.to_be_bytes());
    info.extend_from_slice(&[0; 20]);
    let err = decode_psd(&psd_with_layer_info(&info)).unwrap_err();
    assert!(err.contains("layer"), "{err}");
}

#[test]
fn layer_name_overrunning_its_extra_data_is_an_error_not_a_panic() {
    // Extra data: empty mask block, empty blending ranges, then a Pascal name
    // of 200 bytes that only exists as padding after the record.
    let mut info = vec![0, 1];
    info.extend(bare_layer_record(9));
    info.extend_from_slice(&[0; 4]); // mask length
    info.extend_from_slice(&[0; 4]); // blending ranges length
    info.push(200); // Pascal name length, data lies beyond the extra data
    info.extend_from_slice(&[0; 300]);
    let err = decode_psd(&psd_with_layer_info(&info)).unwrap_err();
    assert!(err.contains("layer"), "{err}");
}

#[test]
fn layer_mask_header_cut_short_by_extra_data_is_ignored_with_a_warning() {
    // Mask length claims 36 bytes, but the extra data ends after 8 of them.
    let mut info = vec![0, 1];
    info.extend(bare_layer_record(12));
    info.extend_from_slice(&36u32.to_be_bytes());
    info.extend_from_slice(&[0; 8]);
    info.extend_from_slice(&[0; 64]); // bytes after the extra data, not ours
    let decoded = decode_psd(&psd_with_layer_info(&info)).unwrap();
    assert_eq!(decoded.layers.len(), 1);
    assert!(decoded.layers[0].mask.is_none());
    assert!(decoded.warnings.iter().any(|w| w.contains("too short")));
}

#[test]
fn latin1_and_unicode_layer_names_survive_export_and_reimport() {
    let mut doc = PhotoDocument::new("names", "Names", 2, 2);
    doc.layers[0].name = "Caf\u{e9} \u{fc}ber".into();
    let mut sign = Layer::new_pixel("sign", "Sign \u{2713} \u{6f22}\u{5b57}");
    sign.opacity = 1.0;
    doc.add_layer(sign);
    let mut canvas = PhotoCanvas::new(doc).unwrap();
    let ids: Vec<String> = canvas
        .document
        .layers
        .iter()
        .map(|l| l.id.clone())
        .collect();
    for id in &ids {
        canvas
            .set_layer_image(id, RgbaImage::solid(2, 2, [9, 8, 7, 255]).unwrap())
            .unwrap();
    }
    let exported = export_psd_reported(&canvas).expect("export");
    let decoded = decode_psd(&exported.bytes).expect("decode");
    assert_eq!(decoded.layers[0].name, "Caf\u{e9} \u{fc}ber");
    assert_eq!(decoded.layers[1].name, "Sign \u{2713} \u{6f22}\u{5b57}");
}

/// A PSD of `width` x `height` whose layer-info block is `info_body`, with no
/// merged image. Layer channels declared with zero length decode as blank planes.
fn psd_sized_with_info(width: u32, height: u32, info_body: &[u8]) -> Vec<u8> {
    let mut section = Vec::new();
    section.extend_from_slice(&(info_body.len() as u32).to_be_bytes());
    section.extend_from_slice(info_body);
    section.extend_from_slice(&0u32.to_be_bytes()); // global layer mask: none
    let mut bytes = b"8BPS".to_vec();
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&[0; 6]);
    bytes.extend_from_slice(&3u16.to_be_bytes()); // header channels
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&8u16.to_be_bytes()); // depth
    bytes.extend_from_slice(&3u16.to_be_bytes()); // RGB
    bytes.extend_from_slice(&[0; 8]); // colour mode data and resources
    bytes.extend_from_slice(&(section.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&section);
    bytes
}

/// One layer record at `rect` (top, left, bottom, right) whose channels `ids`
/// are all declared with zero length, so no channel bytes follow the records.
fn zero_length_record(rect: (i32, i32, i32, i32), ids: &[i16]) -> Vec<u8> {
    let (top, left, bottom, right) = rect;
    let mut info = Vec::new();
    for v in [top, left, bottom, right] {
        info.extend_from_slice(&v.to_be_bytes());
    }
    info.extend_from_slice(&(ids.len() as u16).to_be_bytes());
    for &id in ids {
        info.extend_from_slice(&id.to_be_bytes());
        info.extend_from_slice(&0u32.to_be_bytes()); // channel length 0
    }
    info.extend_from_slice(b"8BIMnorm");
    info.extend_from_slice(&[255, 0, 0, 0]); // opacity, clipping, flags, filler
    info.extend_from_slice(&12u32.to_be_bytes()); // extra data: mask, ranges, name
    info.extend_from_slice(&[0; 12]);
    info
}

/// Layer info for `count` identical zero-length layers covering `w` x `h`.
fn zero_length_layers(count: usize, w: i32, h: i32, ids: &[i16]) -> Vec<u8> {
    let mut info = (count as i16).to_be_bytes().to_vec();
    for _ in 0..count {
        info.extend(zero_length_record((0, 0, h, w), ids));
    }
    info
}

#[test]
fn layer_budget_counts_each_layers_planes_and_image_together() {
    // 80 layers of 2000x2000 with three channels. Each layer holds three 4 MB
    // planes and a 16 MB RGBA image at once: 80 x 28 MB is over the 2 GiB
    // budget, while the planes or the image alone would fit.
    let info = zero_length_layers(80, 2000, 2000, &[0, 1, 2]);
    let err = decode_psd(&psd_sized_with_info(2000, 2000, &info)).unwrap_err();
    assert!(err.contains("memory"), "{err}");
}

#[test]
fn extreme_layer_origins_import_without_overflow() {
    // Origins at the i32 limits: offsets must saturate, never wrap or panic.
    let ids = [0, 1, 2, -1];
    let mut info = 2i16.to_be_bytes().to_vec();
    info.extend(zero_length_record(
        (i32::MAX - 1, i32::MAX - 1, i32::MAX, i32::MAX),
        &ids,
    ));
    info.extend(zero_length_record(
        (i32::MIN, i32::MIN, i32::MIN + 1, i32::MIN + 1),
        &ids,
    ));
    let bytes = psd_sized_with_info(4, 4, &info);
    let imported = import_psd(&bytes).expect("extreme origins are off canvas, not fatal");
    assert_eq!(imported.canvas.document.layers.len(), 2);
}

#[test]
fn export_refuses_layers_past_the_memory_budget_before_allocating() {
    // 10000x10000 is the largest document. Three pixel layers need about
    // 23 bytes per pixel of export buffers: over the 2 GiB budget.
    let mut doc = crate::PhotoDocument::new("big", "Big", 10_000, 10_000);
    for i in 0..2 {
        doc.add_layer(crate::Layer::new_pixel(
            format!("extra-{i}"),
            format!("Extra {i}"),
        ));
    }
    let canvas = crate::PhotoCanvas::new(doc).unwrap();
    let Err(err) = export_psd_reported(&canvas) else {
        panic!("export past the budget must be refused");
    };
    assert!(err.contains("memory"), "{err}");
}

#[test]
fn layer_mask_density_parameters_are_skipped_before_the_real_mask() {
    // User-mask density (flag bit 4, present bit 1) sits ahead of the real
    // mask's rectangle and must be skipped, not read as part of it.
    let mut mask = Vec::new();
    for v in [0i32, 0, 0, 0] {
        mask.extend_from_slice(&v.to_be_bytes()); // user rectangle: empty
    }
    mask.extend_from_slice(&[255, 0x10, 0x01, 0x80]); // default, flags, present, density
    mask.extend_from_slice(&[0, 255]); // real mask: flags, default colour
    for v in [1i32, 1, 3, 3] {
        mask.extend_from_slice(&v.to_be_bytes()); // real rectangle: 2x2 at (1,1)
    }
    let mut extra = (mask.len() as u32).to_be_bytes().to_vec();
    extra.extend_from_slice(&mask);
    extra.extend_from_slice(&[0, 0, 0, 0]); // blending ranges: none
    extra.extend_from_slice(&[0, 0, 0, 0]); // name: empty, padded
    let mut record = Vec::new();
    for v in [0i32, 0, 4, 4] {
        record.extend_from_slice(&v.to_be_bytes());
    }
    record.extend_from_slice(&4u16.to_be_bytes());
    for id in [0i16, 1, 2, -3] {
        record.extend_from_slice(&id.to_be_bytes());
        record.extend_from_slice(&0u32.to_be_bytes()); // zero-length channels
    }
    record.extend_from_slice(b"8BIMnorm");
    record.extend_from_slice(&[255, 0, 0, 0]);
    record.extend_from_slice(&(extra.len() as u32).to_be_bytes());
    record.extend_from_slice(&extra);
    let mut info = 1i16.to_be_bytes().to_vec();
    info.extend_from_slice(&record);
    let decoded = decode_psd(&psd_sized_with_info(4, 4, &info)).unwrap();
    let mask = decoded.layers[0].mask.as_ref().expect("real mask read");
    assert_eq!((mask.left, mask.top, mask.right, mask.bottom), (1, 1, 3, 3));
    assert_eq!(mask.data.len(), 4);
}
