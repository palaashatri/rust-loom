//! Synthetic PSD/PSB fixture builders shared by the PSD tests.
//!
//! The builders write the on-disk layout directly (layer records,
//! channel blocks with raw or literal-PackBits data, merged section)
//! so decoder tests can cover depth 8/16, PSD/PSB length variants and
//! raw/RLE channels without binary fixture files.

fn push16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn push32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn pushi32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}
/// Section/channel lengths: 4 bytes in PSD, 8 in PSB.
fn push_section_len(out: &mut Vec<u8>, v: usize, psb: bool) {
    if psb {
        out.extend_from_slice(&(v as u64).to_be_bytes());
    } else {
        push32(out, v as u32);
    }
}
/// RLE row counts: 2 bytes in PSD, 4 in PSB.
fn push_count(out: &mut Vec<u8>, v: usize, psb: bool) {
    if psb {
        push32(out, v as u32);
    } else {
        push16(out, v as u16);
    }
}

// (left, top, right, bottom, default colour, plane, compression)
pub(crate) type FixtureMask = (i32, i32, i32, i32, u8, Vec<u8>, u16);

pub(crate) struct FixtureLayer {
    pub(crate) name: &'static str,
    pub(crate) rect: (i32, i32, i32, i32), // left, top, right, bottom
    pub(crate) blend: [u8; 4],
    pub(crate) opacity: u8,
    pub(crate) visible: bool,
    pub(crate) channels: Vec<(i16, Vec<u8>, u16)>, // id, plane bytes, compression
    pub(crate) mask: Option<FixtureMask>,
    pub(crate) clipping: u8,
}

fn packbits_encode_row(row: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in row.chunks(128) {
        out.push((chunk.len() - 1) as u8);
        out.extend_from_slice(chunk);
    }
    if out.is_empty() {
        out.push(128);
    }
    out
}

fn channel_block(plane: &[u8], row_bytes: usize, compression: u16, psb: bool) -> Vec<u8> {
    let mut block = Vec::new();
    push16(&mut block, compression);
    if compression == 1 {
        let h = plane.len().checked_div(row_bytes).unwrap_or(0);
        let rows: Vec<Vec<u8>> = (0..h)
            .map(|y| packbits_encode_row(&plane[y * row_bytes..(y + 1) * row_bytes]))
            .collect();
        for row in &rows {
            push_count(&mut block, row.len(), psb);
        }
        for row in &rows {
            block.extend_from_slice(row);
        }
    } else {
        block.extend_from_slice(plane);
    }
    block
}

pub(crate) fn build_psd(
    width: u32,
    height: u32,
    layers: &[FixtureLayer],
    merged: Option<([u8; 4], u16)>,
    merged_planes: Option<Vec<Vec<u8>>>,
) -> Vec<u8> {
    build_psd_ex(width, height, layers, merged, merged_planes, 8, false)
}

pub(crate) fn build_psd_ex(
    width: u32,
    height: u32,
    layers: &[FixtureLayer],
    merged: Option<([u8; 4], u16)>,
    merged_planes: Option<Vec<Vec<u8>>>,
    depth: u16,
    psb: bool,
) -> Vec<u8> {
    let bps = if depth == 16 { 2usize } else { 1usize };
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"8BPS");
    push16(&mut out, if psb { 2 } else { 1 });
    out.extend_from_slice(&[0u8; 6]);
    push16(&mut out, 3);
    push32(&mut out, height);
    push32(&mut out, width);
    push16(&mut out, depth);
    push16(&mut out, 3);
    push32(&mut out, 0);
    push32(&mut out, 0);
    if layers.is_empty() {
        push_section_len(&mut out, 0, psb);
    } else {
        let mut records: Vec<u8> = Vec::new();
        let mut channel_data: Vec<u8> = Vec::new();
        for layer in layers {
            let (left, top, right, bottom) = layer.rect;
            let w = (right - left).max(0) as usize;
            let mut blocks: Vec<(i16, Vec<u8>)> = Vec::new();
            for (cid, plane, comp) in &layer.channels {
                blocks.push((*cid, channel_block(plane, w * bps, *comp, psb)));
            }
            if let Some((ml, _mt, mr, _mb, _def, mplane, mcomp)) = &layer.mask {
                let mw = (mr - ml).max(0) as usize;
                blocks.push((-2, channel_block(mplane, mw * bps, *mcomp, psb)));
            }
            pushi32(&mut records, top);
            pushi32(&mut records, left);
            pushi32(&mut records, bottom);
            pushi32(&mut records, right);
            push16(&mut records, blocks.len() as u16);
            for (cid, block) in &blocks {
                records.extend_from_slice(&cid.to_be_bytes());
                push_section_len(&mut records, block.len(), psb);
            }
            records.extend_from_slice(b"8BIM");
            records.extend_from_slice(&layer.blend);
            records.push(layer.opacity);
            records.push(layer.clipping);
            records.push(if layer.visible { 0 } else { 2 } | 8);
            records.push(0);
            let mut extra: Vec<u8> = Vec::new();
            if let Some((ml, mt, mr, mb, def, _p, _c)) = &layer.mask {
                push32(&mut extra, 20);
                pushi32(&mut extra, *mt);
                pushi32(&mut extra, *ml);
                pushi32(&mut extra, *mb);
                pushi32(&mut extra, *mr);
                extra.push(*def);
                extra.push(0);
                extra.extend_from_slice(&[0, 0]);
            } else {
                push32(&mut extra, 0);
            }
            push32(&mut extra, 0);
            let name_bytes = layer.name.as_bytes();
            extra.push(name_bytes.len() as u8);
            extra.extend_from_slice(name_bytes);
            let field = 1 + name_bytes.len();
            let pad = (4 - field % 4) % 4;
            extra.extend(std::iter::repeat(0u8).take(pad));
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
            push32(&mut records, extra.len() as u32);
            records.extend_from_slice(&extra);
            for (_, block) in &blocks {
                channel_data.extend_from_slice(block);
            }
        }
        let mut info: Vec<u8> = Vec::new();
        info.extend_from_slice(&(layers.len() as i16).to_be_bytes());
        info.extend_from_slice(&records);
        info.extend_from_slice(&channel_data);
        if info.len() % 2 == 1 {
            info.push(0);
        }
        let mut section: Vec<u8> = Vec::new();
        push_section_len(&mut section, info.len(), psb);
        section.extend_from_slice(&info);
        push32(&mut section, 0); // global layer mask info length (4 bytes in both)
        push_section_len(&mut out, section.len(), psb);
        out.extend_from_slice(&section);
    }
    if let Some((_, comp)) = merged {
        let planes = merged_planes.expect("merged planes");
        push16(&mut out, comp);
        if comp == 1 {
            let h = height as usize;
            let row_bytes = width as usize * bps;
            let mut rows: Vec<Vec<u8>> = Vec::new();
            for plane in &planes {
                for y in 0..h {
                    rows.push(packbits_encode_row(
                        &plane[y * row_bytes..(y + 1) * row_bytes],
                    ));
                }
            }
            for row in &rows {
                push_count(&mut out, row.len(), psb);
            }
            for row in &rows {
                out.extend_from_slice(row);
            }
        } else {
            for plane in &planes {
                out.extend_from_slice(plane);
            }
        }
    }
    out
}

/// One 10x10 layer whose channel blocks declare zero length (the decoder
/// returns zero planes for those), so mask rectangles of any size can be
/// exercised without writing matching plane data. `user_mask` and the
/// optional `real_mask` are `(width, height)` rectangles at `(0, 0)`.
pub(crate) fn build_psd_mask_rects(
    user_mask: (i32, i32),
    real_mask: Option<(i32, i32)>,
) -> Vec<u8> {
    let mut channel_ids = vec![0i16, 1, 2, -1, -2];
    if real_mask.is_some() {
        channel_ids.push(-3);
    }
    let mut records: Vec<u8> = Vec::new();
    pushi32(&mut records, 0);
    pushi32(&mut records, 0);
    pushi32(&mut records, 10);
    pushi32(&mut records, 10);
    push16(&mut records, channel_ids.len() as u16);
    for cid in &channel_ids {
        records.extend_from_slice(&cid.to_be_bytes());
        push32(&mut records, 0);
    }
    records.extend_from_slice(b"8BIM");
    records.extend_from_slice(b"norm");
    records.push(255);
    records.push(0);
    records.push(8);
    records.push(0);
    let mut extra: Vec<u8> = Vec::new();
    push32(&mut extra, if real_mask.is_some() { 36 } else { 20 });
    pushi32(&mut extra, 0);
    pushi32(&mut extra, 0);
    pushi32(&mut extra, user_mask.1);
    pushi32(&mut extra, user_mask.0);
    extra.push(255);
    extra.push(0);
    match real_mask {
        Some((rw, rh)) => {
            extra.push(0);
            extra.push(255);
            pushi32(&mut extra, 0);
            pushi32(&mut extra, 0);
            pushi32(&mut extra, rh);
            pushi32(&mut extra, rw);
        }
        None => extra.extend_from_slice(&[0, 0]),
    }
    push32(&mut extra, 0);
    extra.push(1);
    extra.push(b'M');
    extra.extend_from_slice(&[0, 0]);
    if extra.len() % 2 == 1 {
        extra.push(0);
    }
    push32(&mut records, extra.len() as u32);
    records.extend_from_slice(&extra);
    let mut info: Vec<u8> = Vec::new();
    info.extend_from_slice(&1i16.to_be_bytes());
    info.extend_from_slice(&records);
    if info.len() % 2 == 1 {
        info.push(0);
    }
    let mut section: Vec<u8> = Vec::new();
    push32(&mut section, info.len() as u32);
    section.extend_from_slice(&info);
    push32(&mut section, 0);
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"8BPS");
    push16(&mut out, 1);
    out.extend_from_slice(&[0u8; 6]);
    push16(&mut out, 3);
    push32(&mut out, 10);
    push32(&mut out, 10);
    push16(&mut out, 8);
    push16(&mut out, 3);
    push32(&mut out, 0);
    push32(&mut out, 0);
    push32(&mut out, section.len() as u32);
    out.extend_from_slice(&section);
    out
}

pub(crate) fn solid_plane(w: usize, h: usize, v: u8) -> Vec<u8> {
    vec![v; w * h]
}

pub(crate) fn rgb_channels(
    w: usize,
    h: usize,
    rgb: [u8; 3],
    comp: u16,
) -> Vec<(i16, Vec<u8>, u16)> {
    vec![
        (0, solid_plane(w, h, rgb[0]), comp),
        (1, solid_plane(w, h, rgb[1]), comp),
        (2, solid_plane(w, h, rgb[2]), comp),
        (-1, solid_plane(w, h, 255), comp),
    ]
}

pub(crate) fn be16(samples: &[u16]) -> Vec<u8> {
    samples.iter().flat_map(|v| v.to_be_bytes()).collect()
}

pub(crate) fn rgb16_channels(
    r: &[u16],
    g: &[u16],
    b: &[u16],
    a: &[u16],
    comp: u16,
) -> Vec<(i16, Vec<u8>, u16)> {
    vec![
        (0, be16(r), comp),
        (1, be16(g), comp),
        (2, be16(b), comp),
        (-1, be16(a), comp),
    ]
}
