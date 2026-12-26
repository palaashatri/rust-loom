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
