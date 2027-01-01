//! Writing a canvas as a PSD file.

use super::*;
use std::borrow::Cow;

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn push_i16(out: &mut Vec<u8>, v: i16) {
    push_u16(out, v as u16);
}
fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn push_i32(out: &mut Vec<u8>, v: i32) {
    push_u32(out, v as u32);
}

struct ExportLayer<'a> {
    name: String,
    blend_key: [u8; 4],
    opacity: u8,
    visible: bool,
    image: Cow<'a, RgbaImage>,
    mask: Option<&'a [u8]>,
}

/// A v1 PSD section length; layers past 4 GiB would be silently truncated.
fn psd_len(len: usize) -> Result<u32, String> {
    u32::try_from(len).map_err(|_| "PSD export layers exceed the 4 GiB format limit".to_string())
}

/// The most an export's buffers may take: the PSD format's own 4 GiB section
/// limit. It is looser than the import budget so that large layered documents
/// can still be exported.
const MAX_EXPORT_BYTES: u64 = 4 << 30;

/// Bytes an export holds at its peak, per pixel: the composite and the merged
/// section cost 8, each layer's channel data and mask cost 5, and a
/// rasterized text or vector layer also keeps its own 4-byte image.
fn export_budget_bytes(pixels: u64, layers: u64, rasterized: u64) -> u64 {
    pixels.saturating_mul(8 + 5 * layers + 4 * rasterized)
}

/// Exports a canvas as an 8-bit RGB PSD (raw channel compression).
pub fn export_psd_reported(canvas: &PhotoCanvas) -> Result<PsdExport, String> {
    canvas.document.validate()?;
    let doc = &canvas.document;
    // Version 1 PSD stops at 30,000 pixels a side; other readers reject more.
    if doc.width > 30_000 || doc.height > 30_000 {
        return Err(format!(
            "PSD export is limited to 30,000 pixels a side; this document is {}x{}",
            doc.width, doc.height
        ));
    }
    // Refuse before any buffer is built. Counting every pixel, text and vector
    // layer is an upper bound: some are skipped below.
    let (mut layer_count, mut raster_count) = (0u64, 0u64);
    for layer in &doc.layers {
        match layer.kind {
            LayerKind::Pixel => layer_count += 1,
            LayerKind::Text | LayerKind::Vector => {
                layer_count += 1;
                raster_count += 1;
            }
            _ => {}
        }
    }
    let pixel_total = u64::from(doc.width) * u64::from(doc.height);
    let needed = export_budget_bytes(pixel_total, layer_count, raster_count);
    if needed > MAX_EXPORT_BYTES {
        return Err(format!(
            "PSD export needs about {} MiB of memory; the limit is {} MiB. Export fewer layers or a smaller document",
            needed >> 20,
            MAX_EXPORT_BYTES >> 20
        ));
    }
    let mut warnings: Vec<String> = Vec::new();
    let composite = canvas.composite()?;
    let canvas_transform_identity = doc.canvas_transform.is_identity();

    let mut export_layers: Vec<ExportLayer> = Vec::new();
    for layer in &doc.layers {
        let needs_raster = layer.kind == LayerKind::Text || layer.kind == LayerKind::Vector;
        let is_pixel = layer.kind == LayerKind::Pixel;
        if !is_pixel && !needs_raster {
            warnings.push(format!(
                "layer '{0}': adjustment/filter layers are not exported as PSD layers in the subset; the effect is preserved in the merged composite",
                layer.name
            ));
            continue;
        }
        if !canvas_transform_identity || !layer.transform.is_identity() || layer.crop.is_some() {
            warnings.push(format!(
                "layer '{0}': transforms/crops are not preserved in the PSD subset; layer is flattened into the merged composite only",
                layer.name
            ));
            continue;
        }
        let image: Cow<RgbaImage> = if is_pixel {
            match canvas.layer_image(&layer.id) {
                Some(img) => Cow::Borrowed(img),
                None => {
                    warnings.push(format!(
                        "layer '{0}': no pixel payload attached; layer omitted from PSD export",
                        layer.name
                    ));
                    continue;
                }
            }
        } else if layer.kind == LayerKind::Text {
            match &layer.text_spec {
                Some(spec) => {
                    match crate::vector_text::rasterize_text_layer_cached(
                        spec, doc.width, doc.height,
                    ) {
                        Ok(img) => Cow::Owned((*img).clone()),
                        Err(e) => {
                            warnings.push(format!(
                                "layer '{}': text rasterization failed ({e}); layer omitted from PSD export",
                                layer.name
                            ));
                            continue;
                        }
                    }
                }
                None => continue,
            }
        } else {
            match &layer.vector_spec {
                Some(spec) => {
                    match crate::vector_text::rasterize_vector_layer_cached(
                        spec, doc.width, doc.height,
                    ) {
                        Ok(img) => Cow::Owned((*img).clone()),
                        Err(e) => {
                            warnings.push(format!(
                                "layer '{}': vector rasterization failed ({e}); layer omitted from PSD export",
                                layer.name
                            ));
                            continue;
                        }
                    }
                }
                None => continue,
            }
        };
        if needs_raster {
            warnings.push(format!(
                "layer '{0}': text/vector layer exported rasterized; editable source is not preserved in the PSD subset",
                layer.name
            ));
        }
        export_layers.push(ExportLayer {
            name: layer.name.clone(),
            blend_key: blend_mode_to_key(&layer.blend_mode),
            opacity: (layer.opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
            visible: layer.visible,
            image,
            mask: canvas.layer_mask(&layer.id),
        });
    }

    // Layer records come first; their channel lengths are known up front, so
    // the channel data is written straight into the output buffer.
    let pixels = doc.width as usize * doc.height as usize;
    let mut records: Vec<u8> = Vec::new();
    let mut channel_bytes = 0usize;
    for layer in &export_layers {
        let channel_count = 4 + usize::from(layer.mask.is_some());
        push_i32(&mut records, 0);
        push_i32(&mut records, 0);
        push_i32(&mut records, doc.height as i32);
        push_i32(&mut records, doc.width as i32);
        push_u16(&mut records, channel_count as u16);
        // Each block is a 2-byte compression field plus its raw samples.
        let mut blocks: Vec<(i16, usize)> = [0i16, 1, 2, -1]
            .iter()
            .map(|&cid| (cid, pixels + 2))
            .collect();
        if let Some(mask) = layer.mask {
            blocks.push((-2, mask.len() + 2));
        }
        for &(cid, len) in &blocks {
            push_i16(&mut records, cid);
            push_u32(&mut records, psd_len(len)?);
            channel_bytes += len;
        }
        records.extend_from_slice(b"8BIM");
        records.extend_from_slice(&layer.blend_key);
        records.push(layer.opacity);
        records.push(0); // clipping: base
        records.push(if layer.visible { 0 } else { 2 } | 8);
        records.push(0); // filler
                         // Extra data.
        let mut extra: Vec<u8> = Vec::new();
        if layer.mask.is_some() {
            push_u32(&mut extra, 20);
            push_i32(&mut extra, 0);
            push_i32(&mut extra, 0);
            push_i32(&mut extra, doc.height as i32);
            push_i32(&mut extra, doc.width as i32);
            extra.push(255);
            extra.push(0);
            extra.extend_from_slice(&[0, 0]);
        } else {
            push_u32(&mut extra, 0);
        }
        push_u32(&mut extra, 0); // blending ranges: none
                                 // Pascal name (lossy for >255 or non-latin1; luni block preserves).
        let mut pascal: Vec<u8> = Vec::new();
        for ch in layer.name.chars() {
            if pascal.len() >= 255 {
                break;
            }
            let code = ch as u32;
            pascal.push(if code <= 255 { code as u8 } else { b'?' });
        }
        extra.push(pascal.len() as u8);
        extra.extend_from_slice(&pascal);
        // Pad the name field (length byte + data) to a multiple of 4.
        let name_field_len = 1 + pascal.len();
        let pad = (4 - name_field_len % 4) % 4;
        extra.extend(std::iter::repeat_n(0u8, pad));
        let needs_luni = !layer.name.is_ascii() || layer.name.len() > 255;
        if needs_luni {
            let units: Vec<u16> = layer.name.encode_utf16().collect();
            let mut data: Vec<u8> = Vec::new();
            push_u32(&mut data, psd_len(units.len())?);
            for u in &units {
                push_u16(&mut data, *u);
            }
            extra.extend_from_slice(b"8BIMluni");
            push_u32(&mut extra, psd_len(data.len())?);
            extra.extend_from_slice(&data);
            if data.len() % 2 == 1 {
                extra.push(0);
            }
        }
        if extra.len() % 2 == 1 {
            extra.push(0);
        }
        push_u32(&mut records, psd_len(extra.len())?);
        records.extend_from_slice(&extra);
    }

    let composite_opaque = composite
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[3] == 255);
    let header_channels: u16 = if composite_opaque { 3 } else { 4 };
    // Layer info: count, records, channel data, then a pad byte if odd.
    let count = i16::try_from(export_layers.len())
        .map_err(|_| "PSD export is limited to 32,767 layers".to_string())?;
    let info_len = 2 + records.len() + channel_bytes;
    let info_padded = info_len + info_len % 2;
    // Header (34 bytes), the layer section with its length field, the merged
    // image's compression field and its planes.
    let section_total = if export_layers.is_empty() {
        4
    } else {
        4 + 4 + info_padded + 4
    };
    let capacity = 34 + section_total + 2 + usize::from(header_channels) * pixels;
    let mut out: Vec<u8> = Vec::with_capacity(capacity);
    out.extend_from_slice(b"8BPS");
    push_u16(&mut out, 1);
    out.extend_from_slice(&[0u8; 6]);
    push_u16(&mut out, header_channels);
    push_u32(&mut out, doc.height);
    push_u32(&mut out, doc.width);
    push_u16(&mut out, 8);
    push_u16(&mut out, 3); // RGB
    push_u32(&mut out, 0); // colour mode data
    push_u32(&mut out, 0); // image resources

    if export_layers.is_empty() {
        push_u32(&mut out, 0); // no layer and mask section
    } else {
        push_u32(&mut out, psd_len(section_total - 4)?);
        push_u32(&mut out, psd_len(info_padded)?);
        push_i16(&mut out, count);
        out.extend_from_slice(&records);
        for layer in &export_layers {
            for channel in 0..4usize {
                push_u16(&mut out, 0);
                out.extend(
                    layer
                        .image
                        .pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|px| px[channel]),
                );
            }
            if let Some(mask) = layer.mask {
                push_u16(&mut out, 0);
                out.extend_from_slice(mask);
            }
        }
        if info_len % 2 == 1 {
            out.push(0);
        }
        push_u32(&mut out, 0); // global layer mask info: none
    }

    // Merged image data (raw).
    push_u16(&mut out, 0);
    for channel in 0..usize::from(header_channels) {
        out.extend(
            composite
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|px| px[channel]),
        );
    }
    Ok(PsdExport {
        bytes: out,
        warnings,
    })
}

/// Exports a canvas as an 8-bit RGB PSD, discarding subset warnings.
/// Use [`export_psd_reported`] to surface them.
pub fn export_psd(canvas: &PhotoCanvas) -> Result<Vec<u8>, String> {
    Ok(export_psd_reported(canvas)?.bytes)
}
