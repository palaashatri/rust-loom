//! Writing a canvas as a PSD file.

use super::*;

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

struct ExportLayer {
    name: String,
    blend_key: [u8; 4],
    opacity: u8,
    visible: bool,
    planes: Vec<(i16, Vec<u8>)>,
    mask: Option<Vec<u8>>,
}

/// A v1 PSD section length; layers past 4 GiB would be silently truncated.
fn psd_len(len: usize) -> Result<u32, String> {
    u32::try_from(len).map_err(|_| "PSD export layers exceed the 4 GiB format limit".to_string())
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
        let image: RgbaImage = if is_pixel {
            match canvas.layer_image(&layer.id) {
                Some(img) => img.clone(),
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
                        Ok(img) => (*img).clone(),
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
                        Ok(img) => (*img).clone(),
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
        let pixels = (doc.width * doc.height) as usize;
        let mut planes: Vec<(i16, Vec<u8>)> = Vec::with_capacity(5);
        for (cid, channel) in [(0i16, 0usize), (1, 1), (2, 2), (-1, 3)] {
            let mut plane = vec![0u8; pixels];
            for (dst, px) in plane.iter_mut().zip(image.pixels.as_chunks::<4>().0.iter()) {
                *dst = px[channel];
            }
            planes.push((cid, plane));
        }
        let mask = canvas.layer_mask(&layer.id).map(|m| m.to_vec());
        export_layers.push(ExportLayer {
            name: layer.name.clone(),
            blend_key: blend_mode_to_key(&layer.blend_mode),
            opacity: (layer.opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
            visible: layer.visible,
            planes,
            mask,
        });
    }

    // Build layer records and channel data (raw compression).
    let mut records: Vec<u8> = Vec::new();
    let mut channel_data: Vec<u8> = Vec::new();
    for layer in &export_layers {
        let channel_count = layer.planes.len() + usize::from(layer.mask.is_some());
        push_i32(&mut records, 0);
        push_i32(&mut records, 0);
        push_i32(&mut records, doc.height as i32);
        push_i32(&mut records, doc.width as i32);
        push_u16(&mut records, channel_count as u16);
        let mut blocks: Vec<(i16, Vec<u8>)> = Vec::new();
        for (cid, plane) in &layer.planes {
            let mut block = Vec::with_capacity(plane.len() + 2);
            push_u16(&mut block, 0);
            block.extend_from_slice(plane);
            blocks.push((*cid, block));
        }
        if let Some(mask) = &layer.mask {
            let mut block = Vec::with_capacity(mask.len() + 2);
            push_u16(&mut block, 0);
            block.extend_from_slice(mask);
            blocks.push((-2, block));
        }
        for (cid, block) in &blocks {
            push_i16(&mut records, *cid);
            push_u32(&mut records, psd_len(block.len())?);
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
        for (_, block) in &blocks {
            channel_data.extend_from_slice(block);
        }
    }

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"8BPS");
    push_u16(&mut out, 1);
    out.extend_from_slice(&[0u8; 6]);
    let composite_opaque = composite
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[3] == 255);
    let header_channels: u16 = if composite_opaque { 3 } else { 4 };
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
        let mut info_body: Vec<u8> = Vec::new();
        let count = i16::try_from(export_layers.len())
            .map_err(|_| "PSD export is limited to 32,767 layers".to_string())?;
        push_i16(&mut info_body, count);
        info_body.extend_from_slice(&records);
        info_body.extend_from_slice(&channel_data);
        if info_body.len() % 2 == 1 {
            info_body.push(0);
        }
        let mut section_body: Vec<u8> = Vec::new();
        push_u32(&mut section_body, psd_len(info_body.len())?);
        section_body.extend_from_slice(&info_body);
        push_u32(&mut section_body, 0); // global layer mask info: none
        push_u32(&mut out, psd_len(section_body.len())?);
        out.extend_from_slice(&section_body);
    }

    // Merged image data (raw).
    push_u16(&mut out, 0);
    let pixels = (doc.width * doc.height) as usize;
    for channel in 0..usize::from(header_channels) {
        for i in 0..pixels {
            out.push(composite.pixels[i * 4 + channel]);
        }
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
