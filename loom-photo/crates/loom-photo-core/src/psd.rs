//! PSD (Photoshop Document) subset: 8-bit RGB, multi-layer.
//!
//! Supported on read: `8BPS` v1 files, 8-bit RGB colour mode, raw and PackBits
//! (RLE) layer/merged channel data, layer records bottom-to-top in file
//! order, Pascal + `luni` Unicode names, layer opacity/blend/visibility,
//! transparency channel and user/real user mask channels as canvas masks.
//! Unsupported blend keys fall back to Normal with a warning; text, vector,
//! group-divider and adjustment layers import as rasterized pixels (group
//! dividers are skipped) with warnings. 16/32-bit, PSB, CMYK/grayscale/etc.
//! colour modes and ZIP channel compression error cleanly instead of guessing.
//!
//! Supported on write: 8-bit RGB PSDs with raw channel data, preserving pixel
//! layer names, opacity, visibility, blend mode and canvas masks; text/vector
//! layers are exported rasterized, adjustment/filter layers and transformed
//! layers are flattened into the merged composite only (with warnings).

use crate::{
    BlendMode, Layer, LayerKind, PhotoCanvas, PhotoDocument, RgbaImage, MAX_REFERENCE_PIXELS,
};
/// Maps a core blend mode to its 4-byte PSD blend-mode key.
pub fn blend_mode_to_key(mode: &BlendMode) -> [u8; 4] {
    match mode {
        BlendMode::Normal => *b"norm",
        BlendMode::Multiply => *b"mul ",
        BlendMode::Screen => *b"scrn",
        BlendMode::Overlay => *b"over",
        BlendMode::Darken => *b"dark",
        BlendMode::Lighten => *b"lite",
        BlendMode::Difference => *b"diff",
        BlendMode::HardLight => *b"hLit",
    }
}

/// Maps a PSD blend-mode key to a core mode. Returns `(mode, mapped)`;
/// unmapped keys (dissolve, soft light, hue, …) fall back to Normal.
pub fn blend_key_to_mode(key: &[u8; 4]) -> (BlendMode, bool) {
    let exact = match key {
        b"norm" => Some(BlendMode::Normal),
        b"mul " => Some(BlendMode::Multiply),
        b"scrn" => Some(BlendMode::Screen),
        b"over" => Some(BlendMode::Overlay),
        b"dark" => Some(BlendMode::Darken),
        b"lite" => Some(BlendMode::Lighten),
        b"diff" => Some(BlendMode::Difference),
        b"hLit" => Some(BlendMode::HardLight),
        _ => None,
    };
    if let Some(mode) = exact {
        return (mode, true);
    }
    let lowered: Vec<u8> = key.iter().map(|b| b.to_ascii_lowercase()).collect();
    let mode = match lowered.as_slice() {
        b"mul " | b"mul\0" => BlendMode::Multiply,
        b"scr " | b"scrn" => BlendMode::Screen,
        b"hlit" => BlendMode::HardLight,
        _ => return (BlendMode::Normal, false),
    };
    (mode, true)
}

/// A decoded layer mask at its stored rectangle size, in canvas polarity
/// (255 reveals the layer, 0 hides it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsdMask {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    /// Fill value outside the mask rectangle (already inverted if the
    /// obsolete invert flag was set).
    pub default_color: u8,
    /// True when the stored rectangle is relative to the layer origin.
    pub position_relative_to_layer: bool,
    pub disabled: bool,
    /// Mask-channel pixels, row-major, `(right-left) * (bottom-top)`.
    pub data: Vec<u8>,
}

impl PsdMask {
    pub fn width(&self) -> usize {
        (self.right - self.left).max(0) as usize
    }
    pub fn height(&self) -> usize {
        (self.bottom - self.top).max(0) as usize
    }
}

/// One decoded PSD layer at its stored rectangle size.
#[derive(Debug, Clone)]
pub struct PsdLayer {
    pub name: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    /// Raw 4-byte PSD blend key.
    pub blend_key: [u8; 4],
    pub visible: bool,
    pub clipping_non_base: bool,
    pub transparency_protected: bool,
    /// Pixels at the layer rectangle size; `None` for empty/group layers.
    pub image: Option<RgbaImage>,
    pub mask: Option<PsdMask>,
    /// True for section-divider records that open/close a layer group.
    pub is_group_divider: bool,
    pub has_text_data: bool,
    pub has_vector_mask: bool,
}

impl PsdLayer {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// A fully decoded PSD file.
#[derive(Debug, Clone)]
pub struct PsdDecoded {
    pub width: u32,
    pub height: u32,
    /// Layers in PSD file order, which is bottom-to-top.
    pub layers: Vec<PsdLayer>,
    /// Merged (flattened) image from the image-data section, if present.
    pub merged: Option<RgbaImage>,
    pub warnings: Vec<String>,
}

/// Result of importing a PSD into a [`PhotoCanvas`].
#[derive(Debug, Clone)]
pub struct PsdImport {
    pub canvas: PhotoCanvas,
    pub warnings: Vec<String>,
    pub merged: Option<RgbaImage>,
}

/// Result of exporting a PSD: bytes plus subset warnings.
#[derive(Debug, Clone)]
pub struct PsdExport {
    pub bytes: Vec<u8>,
    pub warnings: Vec<String>,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    fn bytes(&mut self, n: usize, ctx: &str) -> Result<&'a [u8], String> {
        if self.remaining() < n {
            return Err(format!(
                "truncated PSD: need {n} bytes for {ctx}, {} remain",
                self.remaining()
            ));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }
    fn skip(&mut self, n: usize, ctx: &str) -> Result<(), String> {
        self.bytes(n, ctx)?;
        Ok(())
    }
    fn u8(&mut self, ctx: &str) -> Result<u8, String> {
        Ok(self.bytes(1, ctx)?[0])
    }
    fn u16(&mut self, ctx: &str) -> Result<u16, String> {
        let b = self.bytes(2, ctx)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn i16(&mut self, ctx: &str) -> Result<i16, String> {
        Ok(self.u16(ctx)? as i16)
    }
    fn u32(&mut self, ctx: &str) -> Result<u32, String> {
        let b = self.bytes(4, ctx)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i32(&mut self, ctx: &str) -> Result<i32, String> {
        Ok(self.u32(ctx)? as i32)
    }
    fn seek(&mut self, pos: usize, ctx: &str) -> Result<(), String> {
        if pos > self.data.len() {
            return Err(format!("PSD offset for {ctx} is beyond end of file"));
        }
        self.pos = pos;
        Ok(())
    }
}

fn check_pixel_count(w: i64, h: i64, ctx: &str) -> Result<usize, String> {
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

/// Decodes one PackBits row into `out` (exactly `out.len()` pixels).
/// Returns the number of source bytes consumed.
fn packbits_row(src: &[u8], out: &mut [u8], ctx: &str) -> Result<usize, String> {
    let mut consumed = 0usize;
    let mut filled = 0usize;
    while filled < out.len() {
        let Some(&header) = src.get(consumed) else {
            return Err(format!(
                "truncated PackBits data in {ctx} at pixel {filled}/{}",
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

#[derive(Debug, Clone)]
struct RawMask {
    top: i32,
    left: i32,
    bottom: i32,
    right: i32,
    default_color: u8,
    flags: u8,
    real: Option<Box<RawMaskReal>>,
}

#[derive(Debug, Clone)]
struct RawMaskReal {
    top: i32,
    left: i32,
    bottom: i32,
    right: i32,
    default_color: u8,
    flags: u8,
}

#[derive(Debug, Clone)]
struct RawRecord {
    top: i32,
    left: i32,
    bottom: i32,
    right: i32,
    channels: Vec<(i16, u32)>,
    blend_key: [u8; 4],
    opacity: u8,
    clipping: u8,
    flags: u8,
    mask_data: Option<RawMask>,
    pascal_name: String,
    luni_name: Option<String>,
    has_text: bool,
    has_vector_mask: bool,
    is_section_divider: bool,
}

fn parse_pascal_name(r: &mut Reader, end: usize, ctx: &str) -> Result<String, String> {
    let len = r.u8(ctx)? as usize;
    let raw = r.bytes(len, ctx)?.to_vec();
    // Field is padded to a multiple of 4 bytes including the length byte.
    let total = 1 + len;
    let pad = (4 - total % 4) % 4;
    let pad = pad.min(end.saturating_sub(r.pos));
    r.skip(pad, ctx)?;
    Ok(raw.iter().map(|&b| b as char).collect())
}

fn parse_tagged_blocks(
    r: &mut Reader,
    end: usize,
    ctx: &str,
) -> Result<(Option<String>, bool, bool, bool), String> {
    let (mut luni, mut has_text, mut has_vector, mut divider) = (None, false, false, false);
    while end - r.pos >= 12 {
        let sig = r.bytes(4, ctx)?.to_vec();
        if sig != b"8BIM" && sig != b"8B64" && sig != b"PhUT" {
            break;
        }
        let key = r.bytes(4, ctx)?.to_vec();
        let size = r.u32(ctx)? as usize;
        if size > end - r.pos {
            return Err(format!(
                "PSD tagged block {ctx} size {size} overruns its section"
            ));
        }
        let data_start = r.pos;
        let data = &r.data[data_start..data_start + size];
        match key.as_slice() {
            b"luni" => {
                if data.len() >= 4 {
                    let units = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
                    let mut wide: Vec<u16> = Vec::with_capacity(units);
                    for i in 0..units {
                        let off = 4 + i * 2;
                        if off + 2 > data.len() {
                            break;
                        }
                        wide.push(u16::from_be_bytes([data[off], data[off + 1]]));
                    }
                    luni = Some(String::from_utf16_lossy(&wide));
                }
            }
            b"tySh" => has_text = true,
            b"vmsk" | b"vscl" => has_vector = true,
            b"lsct" | b"lsdk" => divider = true,
            _ => {}
        }
        r.skip(size, ctx)?;
        if size % 2 == 1 && r.pos < end {
            r.skip(1, ctx)?; // data padded to even
        }
    }
    Ok((luni, has_text, has_vector, divider))
}

fn parse_record(r: &mut Reader, warnings: &mut Vec<String>) -> Result<RawRecord, String> {
    let top = r.i32("layer rect top")?;
    let left = r.i32("layer rect left")?;
    let bottom = r.i32("layer rect bottom")?;
    let right = r.i32("layer rect right")?;
    let count = r.u16("layer channel count")? as usize;
    let mut channels = Vec::with_capacity(count);
    for _ in 0..count {
        let id = r.i16("channel id")?;
        let len = r.u32("channel length")?;
        channels.push((id, len));
    }
    let sig = r.bytes(4, "blend signature")?.to_vec();
    if sig != b"8BIM" {
        warnings.push(format!(
            "layer at ({left},{top}): blend signature {:?} is not 8BIM; continuing",
            String::from_utf8_lossy(&sig)
        ));
    }
    let mut blend_key = [0u8; 4];
    blend_key.copy_from_slice(r.bytes(4, "blend mode key")?);
    let opacity = r.u8("layer opacity")?;
    let clipping = r.u8("layer clipping")?;
    let flags = r.u8("layer flags")?;
    r.skip(1, "layer filler")?;
    let extra_len = r.u32("layer extra length")? as usize;
    let extra_end = r
        .pos
        .checked_add(extra_len)
        .ok_or("PSD layer extra length overflow")?;
    if extra_end > r.data.len() {
        return Err("truncated PSD: layer extra data overruns file".into());
    }
    let has_real_channel = channels.iter().any(|(id, _)| *id == -3);
    let mut mask_data: Option<RawMask> = None;
    let mask_len = r.u32("layer mask data length")? as usize;
    let mask_end = r.pos + mask_len.min(extra_end - r.pos);
    if mask_len >= 18 {
        let mtop = r.i32("mask rect top")?;
        let mleft = r.i32("mask rect left")?;
        let mbottom = r.i32("mask rect bottom")?;
        let mright = r.i32("mask rect right")?;
        let default_color = r.u8("mask default color")?;
        let mflags = r.u8("mask flags")?;
        let mut real = None;
        if has_real_channel && mask_end - r.pos >= 18 {
            let rflags = r.u8("real mask flags")?;
            let rdefault = r.u8("real mask default color")?;
            let rtop = r.i32("real mask top")?;
            let rleft = r.i32("real mask left")?;
            let rbottom = r.i32("real mask bottom")?;
            let rright = r.i32("real mask right")?;
            real = Some(Box::new(RawMaskReal {
                top: rtop,
                left: rleft,
                bottom: rbottom,
                right: rright,
                default_color: rdefault,
                flags: rflags,
            }));
        }
        mask_data = Some(RawMask {
            top: mtop,
            left: mleft,
            bottom: mbottom,
            right: mright,
            default_color,
            flags: mflags,
            real,
        });
    } else if mask_len > 0 {
        warnings.push(format!(
            "layer at ({left},{top}): layer mask block of {mask_len} bytes is too short; ignored"
        ));
    }
    r.seek(mask_end, "layer mask data")?;
    if extra_end - r.pos >= 4 {
        let ranges_len = r.u32("blending ranges length")? as usize;
        let ranges_end = (r.pos + ranges_len).min(extra_end);
        r.seek(ranges_end, "blending ranges")?;
    }
    let pascal_name = if r.pos < extra_end {
        parse_pascal_name(r, extra_end, "layer name")?
    } else {
        String::new()
    };
    let (luni_name, has_text, has_vector_mask, is_section_divider) =
        parse_tagged_blocks(r, extra_end, "layer tagged blocks")?;
    r.seek(extra_end, "layer extra data")?;
    Ok(RawRecord {
        top,
        left,
        bottom,
        right,
        channels,
        blend_key,
        opacity,
        clipping,
        flags,
        mask_data,
        pascal_name,
        luni_name,
        has_text,
        has_vector_mask,
        is_section_divider,
    })
}

/// Decodes one layer channel block positioned at `channel_start`.
fn decode_layer_channel(
    r: &mut Reader,
    declared_len: u32,
    w: usize,
    h: usize,
    ctx: &str,
    warnings: &mut Vec<String>,
) -> Result<Vec<u8>, String> {
    let pixels = w.checked_mul(h).ok_or("PSD channel size overflow")?;
    if declared_len == 0 {
        return Ok(vec![0u8; pixels]);
    }
    if declared_len == 1 {
        warnings.push(format!(
            "{ctx}: channel length 1 is invalid; one stray byte skipped"
        ));
        r.skip(1, ctx)?;
        return Ok(vec![0u8; pixels]);
    }
    let start = r.pos;
    let channel_end = start + declared_len as usize;
    if channel_end > r.data.len() {
        return Err(format!("truncated PSD: {ctx} channel data overruns file"));
    }
    let compression = r.u16(ctx)?;
    let mut out = vec![0u8; pixels];
    match compression {
        0 => {
            if channel_end - r.pos < pixels {
                return Err(format!("truncated raw PSD channel {ctx}"));
            }
            out.copy_from_slice(&r.data[r.pos..r.pos + pixels]);
            r.pos += pixels;
        }
        1 => {
            let mut counts = Vec::with_capacity(h);
            for _ in 0..h {
                counts.push(r.u16(ctx)? as usize);
            }
            for y in 0..h {
                let row_len = counts[y];
                if row_len == 0 {
                    if w > 0 {
                        return Err(format!("PackBits row of {ctx} has length 0"));
                    }
                    continue;
                }
                if r.pos + row_len > channel_end {
                    return Err(format!("PackBits row of {ctx} overruns channel"));
                }
                let seg = &r.data[r.pos..r.pos + row_len];
                packbits_row(seg, &mut out[y * w..(y + 1) * w], ctx)?;
                r.pos += row_len;
            }
        }
        2 | 3 => {
            return Err(format!(
                "unsupported PSD channel compression {compression} in {ctx} (ZIP); subset supports raw and PackBits"
            ));
        }
        other => return Err(format!("unknown PSD channel compression {other} in {ctx}")),
    }
    r.seek(channel_end, ctx)?;
    Ok(out)
}

fn channel_lookup(channels: &[(i16, Vec<u8>)], id: i16) -> Option<&[u8]> {
    channels
        .iter()
        .find(|(cid, _)| *cid == id)
        .map(|(_, d)| d.as_slice())
}

/// Decodes the merged image-data section. Returns `None` with a warning when
/// the section is absent or uses an unsupported compression.
fn decode_merged(
    r: &mut Reader,
    width: u32,
    height: u32,
    header_channels: u16,
    warnings: &mut Vec<String>,
) -> Result<Option<RgbaImage>, String> {
    if r.remaining() < 2 {
        warnings.push("PSD has no merged image-data section".into());
        return Ok(None);
    }
    let channels = header_channels as usize;
    if !(3..=4).contains(&channels) {
        warnings.push(format!(
            "merged image has {channels} channels, expected 3 or 4 for RGB; merged image unavailable"
        ));
        return Ok(None);
    }
    let w = width as usize;
    let h = height as usize;
    let pixels = w * h;
    let compression = r.u16("merged image compression")?;
    let mut planes: Vec<Vec<u8>> = vec![vec![0u8; pixels]; channels];
    match compression {
        0 => {
            let need = pixels.checked_mul(channels).ok_or("merged size overflow")?;
            if r.remaining() < need {
                return Err("truncated PSD merged image data".into());
            }
            for plane in &mut planes {
                plane.copy_from_slice(&r.data[r.pos..r.pos + pixels]);
                r.pos += pixels;
            }
        }
        1 => {
            let total_rows = h.checked_mul(channels).ok_or("merged size overflow")?;
            let mut counts = Vec::with_capacity(total_rows);
            for _ in 0..total_rows {
                counts.push(r.u16("merged RLE row counts")? as usize);
            }
            for (c, plane) in planes.iter_mut().enumerate() {
                for y in 0..h {
                    let row_len = counts[c * h + y];
                    if r.remaining() < row_len {
                        return Err("truncated PSD merged RLE data".into());
                    }
                    let seg = &r.data[r.pos..r.pos + row_len];
                    if row_len > 0 {
                        packbits_row(seg, &mut plane[y * w..(y + 1) * w], "merged image")?;
                    }
                    r.pos += row_len;
                }
            }
        }
        2 | 3 => {
            warnings.push(format!(
                "merged image uses ZIP compression {compression}; merged image unavailable in subset"
            ));
            return Ok(None);
        }
        other => return Err(format!("unknown PSD merged compression {other}")),
    }
    let mut image = RgbaImage::transparent(width, height)?;
    for i in 0..pixels {
        image.pixels[i * 4] = planes[0][i];
        image.pixels[i * 4 + 1] = planes[1][i];
        image.pixels[i * 4 + 2] = planes[2][i];
        image.pixels[i * 4 + 3] = if channels == 4 { planes[3][i] } else { 255 };
    }
    Ok(Some(image))
}

/// Decodes an 8-bit RGB PSD into layer records plus the merged image.
pub fn decode_psd(bytes: &[u8]) -> Result<PsdDecoded, String> {
    let mut warnings: Vec<String> = Vec::new();
    let mut r = Reader::new(bytes);
    let sig = r.bytes(4, "PSD signature")?.to_vec();
    if sig == b"8BPB" {
        return Err("PSB large-document files are not supported; save as PSD (8BPS)".into());
    }
    if sig != b"8BPS" {
        return Err(format!(
            "not a PSD file (signature {:?}); expected 8BPS",
            String::from_utf8_lossy(&sig)
        ));
    }
    let version = r.u16("PSD version")?;
    if version != 1 {
        return Err(format!(
            "unsupported PSD version {version}; subset supports version 1"
        ));
    }
    r.skip(6, "PSD reserved header")?;
    let header_channels = r.u16("PSD channel count")?;
    if !(1..=56).contains(&header_channels) {
        return Err(format!(
            "PSD header channel count {header_channels} is outside 1..=56"
        ));
    }
    let height = r.u32("PSD height")?;
    let width = r.u32("PSD width")?;
    if width == 0 || height == 0 || width > 30_000 || height > 30_000 {
        return Err(format!(
            "PSD dimensions {width}x{height} are outside 1..=30000"
        ));
    }
    check_pixel_count(width as i64, height as i64, "document")?;
    let depth = r.u16("PSD depth")?;
    if depth != 8 {
        return Err(format!(
            "unsupported PSD bit depth {depth}; subset supports 8-bit only"
        ));
    }
    let color_mode = r.u16("PSD colour mode")?;
    if color_mode != 3 {
        return Err(format!(
            "unsupported PSD colour mode {color_mode}; subset supports RGB (3) only"
        ));
    }
    let color_len = r.u32("colour mode data length")? as usize;
    r.skip(color_len, "colour mode data")?;
    let resources_len = r.u32("image resources length")? as usize;
    r.skip(resources_len, "image resources")?;

    let layer_section_len = r.u32("layer and mask section length")? as usize;
    let layer_section_end = r.pos + layer_section_len;
    if layer_section_end > bytes.len() {
        return Err("truncated PSD: layer and mask section overruns file".into());
    }
    let mut records: Vec<RawRecord> = Vec::new();
    let mut record_channels: Vec<Vec<(i16, Vec<u8>)>> = Vec::new();
    if layer_section_len > 0 {
        let info_len = r.u32("layer info length")? as usize;
        let info_end = r.pos + info_len;
        if info_len > 0 {
            if info_end > layer_section_end {
                return Err("PSD layer info overruns layer and mask section".into());
            }
            let signed_count = r.i16("layer count")?;
            if signed_count < 0 {
                warnings.push(
                    "negative layer count: file carries a merged-transparency alpha channel; records still treated as layers"
                        .into(),
                );
            }
            let count = signed_count.unsigned_abs() as usize;
            for _ in 0..count {
                records.push(parse_record(&mut r, &mut warnings)?);
            }
            for (index, record) in records.iter().enumerate() {
                let (lw, lh) = (
                    (record.right - record.left) as i64,
                    (record.bottom - record.top) as i64,
                );
                check_pixel_count(lw, lh, "layer")?;
                let ctx = format!("layer {} channel data", index + 1);
                let mut decoded: Vec<(i16, Vec<u8>)> = Vec::with_capacity(record.channels.len());
                for &(cid, clen) in &record.channels {
                    let (cw, ch) = if cid == -2 {
                        match &record.mask_data {
                            Some(m) => (
                                (m.right - m.left).max(0) as usize,
                                (m.bottom - m.top).max(0) as usize,
                            ),
                            None => (lw.max(0) as usize, lh.max(0) as usize),
                        }
                    } else if cid == -3 {
                        match &record.mask_data {
                            Some(m) if m.real.is_some() => {
                                let real = m.real.as_ref().unwrap();
                                (
                                    (real.right - real.left).max(0) as usize,
                                    (real.bottom - real.top).max(0) as usize,
                                )
                            }
                            _ => (lw.max(0) as usize, lh.max(0) as usize),
                        }
                    } else {
                        (lw.max(0) as usize, lh.max(0) as usize)
                    };
                    let data = decode_layer_channel(&mut r, clen, cw, ch, &ctx, &mut warnings)?;
                    decoded.push((cid, data));
                }
                record_channels.push(decoded);
            }
            r.seek(info_end, "layer info")?;
        }
        r.seek(layer_section_end, "layer and mask section")?;
    }

    let merged = decode_merged(&mut r, width, height, header_channels, &mut warnings)?;

    let mut layers: Vec<PsdLayer> = Vec::new();
    for (record, channels_data) in records.into_iter().zip(record_channels) {
        let name = record
            .luni_name
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or(record.pascal_name.clone());
        let (blend_mode, mapped) = blend_key_to_mode(&record.blend_key);
        if !mapped {
            warnings.push(format!(
                "layer '{name}': blend mode '{}' is outside the supported subset; imported as Normal",
                String::from_utf8_lossy(&record.blend_key)
            ));
        }
        if record.clipping != 0 {
            warnings.push(format!(
                "layer '{name}': clipped to layer below in source; clipping is not preserved by the core model"
            ));
        }
        if record.has_text {
            warnings.push(format!(
                "layer '{name}': text layer imported rasterized; editable text metadata is not preserved in the subset"
            ));
        }
        if record.has_vector_mask {
            warnings.push(format!(
                "layer '{name}': vector mask present; imported rasterized mask only"
            ));
        }
        if record.is_section_divider {
            warnings.push(format!(
                "layer '{name}': group divider; layer groups are flattened in the subset"
            ));
        }
        let lw = (record.right - record.left).max(0) as usize;
        let lh = (record.bottom - record.top).max(0) as usize;
        // Channel-id conventions: modern files use -1 for transparency and
        // 0/1/2 for R/G/B; older files use 0 for transparency and 1/2/3
        // for R/G/B. Prefer the modern reading whenever -1 is present.
        let has = |id: i16| channels_data.iter().any(|(cid, _)| *cid == id);
        let (rid, gid, bid, aid) = if has(-1) {
            (0, 1, 2, -1)
        } else if has(3) && has(0) {
            (1, 2, 3, 0)
        } else if has(3) && !has(0) {
            (1, 2, 3, -1)
        } else {
            (0, 1, 2, -1)
        };
        let rplane = channel_lookup(&channels_data, rid);
        let gplane = channel_lookup(&channels_data, gid);
        let bplane = channel_lookup(&channels_data, bid);
        let aplane = channel_lookup(&channels_data, aid);
        let extras: Vec<i16> = channels_data
            .iter()
            .map(|(cid, _)| *cid)
            .filter(|cid| !matches!(cid, -3..=3))
            .collect();
        if !extras.is_empty() {
            warnings.push(format!(
                "layer '{name}': extra channels {extras:?} ignored in RGB subset"
            ));
        }
        let image = if lw == 0 || lh == 0 {
            None
        } else {
            let mut img = RgbaImage::transparent(lw as u32, lh as u32)?;
            for i in 0..lw * lh {
                img.pixels[i * 4] = rplane.map_or(0, |p| p[i]);
                img.pixels[i * 4 + 1] = gplane.map_or(0, |p| p[i]);
                img.pixels[i * 4 + 2] = bplane.map_or(0, |p| p[i]);
                img.pixels[i * 4 + 3] = match aplane {
                    Some(_) => channel_lookup(&channels_data, aid).map_or(255, |p| p[i]),
                    None => 255,
                };
            }
            Some(img)
        };
        // Mask: prefer the real user mask (-3, final composite) over -2.
        let mask = build_mask(&record, &channels_data, &name, &mut warnings);
        layers.push(PsdLayer {
            name,
            left: record.left,
            top: record.top,
            right: record.right,
            bottom: record.bottom,
            opacity: record.opacity as f32 / 255.0,
            blend_mode,
            blend_key: record.blend_key,
            // Photoshop sets bit 1 for hidden layers.
            visible: record.flags & 2 == 0,
            clipping_non_base: record.clipping != 0,
            transparency_protected: record.flags & 1 != 0,
            image,
            mask,
            is_group_divider: record.is_section_divider,
            has_text_data: record.has_text,
            has_vector_mask: record.has_vector_mask,
        });
    }
    Ok(PsdDecoded {
        width,
        height,
        layers,
        merged,
        warnings,
    })
}

fn build_mask(
    record: &RawRecord,
    channels_data: &[(i16, Vec<u8>)],
    name: &str,
    warnings: &mut Vec<String>,
) -> Option<PsdMask> {
    let mask_data = record.mask_data.as_ref()?;
    let use_real = channel_lookup(channels_data, -3).is_some() && mask_data.real.is_some();
    let (cid, rect, default_color, flags) = if use_real {
        let real = mask_data.real.as_ref().unwrap();
        (
            -3,
            (real.left, real.top, real.right, real.bottom),
            real.default_color,
            real.flags,
        )
    } else {
        (
            -2,
            (
                mask_data.left,
                mask_data.top,
                mask_data.right,
                mask_data.bottom,
            ),
            mask_data.default_color,
            mask_data.flags,
        )
    };
    let disabled = flags & 2 != 0;
    if disabled {
        warnings.push(format!(
            "layer '{name}': layer mask is disabled in source; mask ignored"
        ));
        return None;
    }
    let data = channel_lookup(channels_data, cid)?.to_vec();
    let invert = flags & 4 != 0;
    let (data, default_color) = if invert {
        warnings.push(format!(
            "layer '{name}': obsolete mask-invert flag set; mask inverted on import"
        ));
        (data.iter().map(|v| 255 - v).collect(), 255 - default_color)
    } else {
        (data, default_color)
    };
    let (left, top, right, bottom) = rect;
    if (right - left).max(0) as usize * (bottom - top).max(0) as usize != data.len() {
        warnings.push(format!(
            "layer '{name}': mask channel size does not match mask rectangle; mask ignored"
        ));
        return None;
    }
    Some(PsdMask {
        left,
        top,
        right,
        bottom,
        default_color,
        position_relative_to_layer: flags & 1 != 0,
        disabled: false,
        data,
    })
}

/// Imports a PSD as a multi-layer [`PhotoCanvas`], embedding each layer
/// rectangle into a document-sized transparent image (the core canvas model
/// stores document-sized layer payloads and masks).
pub fn import_psd_named(bytes: &[u8], name_hint: Option<&str>) -> Result<PsdImport, String> {
    let decoded = decode_psd(bytes)?;
    let mut warnings = decoded.warnings.clone();
    let name = name_hint
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("Imported PSD")
        .to_string();
    let mut doc = PhotoDocument::new("imported-psd", name, decoded.width, decoded.height);
    doc.layers.clear();
    let doc_w = decoded.width as i32;
    let doc_h = decoded.height as i32;
    let mut images: Vec<(String, RgbaImage)> = Vec::new();
    let mut masks: Vec<(String, Vec<u8>)> = Vec::new();
    let mut counter = 0usize;
    for psd_layer in &decoded.layers {
        if psd_layer.is_group_divider {
            continue;
        }
        let Some(src) = &psd_layer.image else {
            warnings.push(format!(
                "layer '{}': empty layer rectangle; skipped on import",
                psd_layer.name
            ));
            continue;
        };
        counter += 1;
        let layer_id = format!("psd-layer-{counter}");
        let layer_name = if psd_layer.name.trim().is_empty() {
            format!("Layer {counter}")
        } else {
            psd_layer.name.clone()
        };
        let mut layer = Layer::new_pixel(layer_id.clone(), layer_name);
        layer.opacity = psd_layer.opacity.clamp(0.0, 1.0);
        layer.blend_mode = psd_layer.blend_mode.clone();
        layer.visible = psd_layer.visible;
        doc.layers.push(layer);
        let mut full = RgbaImage::transparent(decoded.width, decoded.height)?;
        for y in 0..src.height as i32 {
            let dy = psd_layer.top + y;
            if dy < 0 || dy >= doc_h {
                continue;
            }
            for x in 0..src.width as i32 {
                let dx = psd_layer.left + x;
                if dx < 0 || dx >= doc_w {
                    continue;
                }
                let p = src.pixel(x as u32, y as u32).unwrap_or([0, 0, 0, 0]);
                full.set_pixel(dx as u32, dy as u32, p);
            }
        }
        images.push((layer_id.clone(), full));
        if let Some(mask) = &psd_layer.mask {
            let (origin_x, origin_y) = if mask.position_relative_to_layer {
                (psd_layer.left, psd_layer.top)
            } else {
                (0, 0)
            };
            let mut full_mask = vec![mask.default_color; (decoded.width * decoded.height) as usize];
            for y in 0..mask.height() as i32 {
                let dy = origin_y + mask.top + y;
                if dy < 0 || dy >= doc_h {
                    continue;
                }
                for x in 0..mask.width() as i32 {
                    let dx = origin_x + mask.left + x;
                    if dx < 0 || dx >= doc_w {
                        continue;
                    }
                    full_mask[dy as usize * decoded.width as usize + dx as usize] =
                        mask.data[y as usize * mask.width() + x as usize];
                }
            }
            masks.push((layer_id, full_mask));
        }
    }
    if doc.layers.is_empty() {
        match &decoded.merged {
            Some(image) => {
                doc.layers
                    .push(Layer::new_pixel("psd-layer-1", "Background"));
                images.push(("psd-layer-1".to_string(), image.clone()));
            }
            None => {
                return Err("PSD contains no usable layers and no merged image data".into());
            }
        }
    }
    doc.active_layer_index = doc.layers.len() - 1;
    let mut canvas = PhotoCanvas::new(doc)?;
    for (layer_id, image) in images {
        canvas.set_layer_image(&layer_id, image)?;
    }
    for (layer_id, mask) in masks {
        canvas.set_layer_mask(&layer_id, mask)?;
    }
    warnings
        .push("PSD resolution metadata is not parsed; document DPI keeps the core default".into());
    Ok(PsdImport {
        canvas,
        warnings,
        merged: decoded.merged.clone(),
    })
}

/// Imports a PSD as a multi-layer canvas named "Imported PSD".
pub fn import_psd(bytes: &[u8]) -> Result<PsdImport, String> {
    import_psd_named(bytes, None)
}

/// Decodes a PSD to a single flattened image: the merged section when
/// present, otherwise the composited layer stack.
pub fn decode_psd_merged(bytes: &[u8]) -> Result<RgbaImage, String> {
    let decoded = decode_psd(bytes)?;
    if let Some(merged) = decoded.merged {
        return Ok(merged);
    }
    if decoded.layers.is_empty() {
        return Err("PSD contains no layers and no merged image data".into());
    }
    let import = import_psd(bytes)?;
    import.canvas.composite()
}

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

/// Exports a canvas as an 8-bit RGB PSD (raw channel compression).
pub fn export_psd_reported(canvas: &PhotoCanvas) -> Result<PsdExport, String> {
    canvas.document.validate()?;
    let doc = &canvas.document;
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
            for i in 0..pixels {
                plane[i] = image.pixels[i * 4 + channel];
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
            push_u32(&mut records, block.len() as u32);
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
        extra.extend(std::iter::repeat(0u8).take(pad));
        let needs_luni = layer.name.chars().any(|c| (c as u32) > 255) || layer.name.len() > 255;
        if needs_luni {
            let units: Vec<u16> = layer.name.encode_utf16().collect();
            let mut data: Vec<u8> = Vec::new();
            push_u32(&mut data, units.len() as u32);
            for u in &units {
                push_u16(&mut data, *u);
            }
            extra.extend_from_slice(b"8BIMluni");
            push_u32(&mut extra, data.len() as u32);
            extra.extend_from_slice(&data);
            if data.len() % 2 == 1 {
                extra.push(0);
            }
        }
        if extra.len() % 2 == 1 {
            extra.push(0);
        }
        push_u32(&mut records, extra.len() as u32);
        records.extend_from_slice(&extra);
        for (_, block) in &blocks {
            channel_data.extend_from_slice(block);
        }
    }

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"8BPS");
    push_u16(&mut out, 1);
    out.extend_from_slice(&[0u8; 6]);
    let composite_opaque = composite.pixels.chunks_exact(4).all(|p| p[3] == 255);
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
        push_i16(&mut info_body, export_layers.len() as i16);
        info_body.extend_from_slice(&records);
        info_body.extend_from_slice(&channel_data);
        if info_body.len() % 2 == 1 {
            info_body.push(0);
        }
        let mut section_body: Vec<u8> = Vec::new();
        push_u32(&mut section_body, info_body.len() as u32);
        section_body.extend_from_slice(&info_body);
        push_u32(&mut section_body, 0); // global layer mask info: none
        push_u32(&mut out, section_body.len() as u32);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BlendMode as BM;

    fn push16(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_be_bytes());
    }
    fn push32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_be_bytes());
    }
    fn pushi32(out: &mut Vec<u8>, v: i32) {
        out.extend_from_slice(&v.to_be_bytes());
    }

    // (left, top, right, bottom, default colour, plane, compression)
    type FixtureMask = (i32, i32, i32, i32, u8, Vec<u8>, u16);

    struct FixtureLayer {
        name: &'static str,
        rect: (i32, i32, i32, i32), // left, top, right, bottom
        blend: [u8; 4],
        opacity: u8,
        visible: bool,
        channels: Vec<(i16, Vec<u8>, u16)>, // id, plane bytes, compression
        mask: Option<FixtureMask>,
        clipping: u8,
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

    fn channel_block(plane: &[u8], w: usize, compression: u16) -> Vec<u8> {
        let mut block = Vec::new();
        push16(&mut block, compression);
        if compression == 1 {
            let h = plane.len().checked_div(w).unwrap_or(0);
            let rows: Vec<Vec<u8>> = (0..h)
                .map(|y| packbits_encode_row(&plane[y * w..(y + 1) * w]))
                .collect();
            for row in &rows {
                push16(&mut block, row.len() as u16);
            }
            for row in &rows {
                block.extend_from_slice(row);
            }
        } else {
            block.extend_from_slice(plane);
        }
        block
    }

    fn build_psd(
        width: u32,
        height: u32,
        layers: &[FixtureLayer],
        merged: Option<([u8; 4], u16)>,
        merged_planes: Option<Vec<Vec<u8>>>,
    ) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"8BPS");
        push16(&mut out, 1);
        out.extend_from_slice(&[0u8; 6]);
        push16(&mut out, 3);
        push32(&mut out, height);
        push32(&mut out, width);
        push16(&mut out, 8);
        push16(&mut out, 3);
        push32(&mut out, 0);
        push32(&mut out, 0);
        if layers.is_empty() {
            push32(&mut out, 0);
        } else {
            let mut records: Vec<u8> = Vec::new();
            let mut channel_data: Vec<u8> = Vec::new();
            for layer in layers {
                let (left, top, right, bottom) = layer.rect;
                let w = (right - left).max(0) as usize;
                let mut blocks: Vec<(i16, Vec<u8>)> = Vec::new();
                for (cid, plane, comp) in &layer.channels {
                    blocks.push((*cid, channel_block(plane, w, *comp)));
                }
                if let Some((ml, _mt, mr, _mb, _def, mplane, mcomp)) = &layer.mask {
                    let mw = (mr - ml).max(0) as usize;
                    blocks.push((-2, channel_block(mplane, mw, *mcomp)));
                }
                pushi32(&mut records, top);
                pushi32(&mut records, left);
                pushi32(&mut records, bottom);
                pushi32(&mut records, right);
                push16(&mut records, blocks.len() as u16);
                for (cid, block) in &blocks {
                    records.extend_from_slice(&cid.to_be_bytes());
                    push32(&mut records, block.len() as u32);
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
            push32(&mut section, info.len() as u32);
            section.extend_from_slice(&info);
            push32(&mut section, 0);
            push32(&mut out, section.len() as u32);
            out.extend_from_slice(&section);
        }
        if let Some((_, comp)) = merged {
            let planes = merged_planes.expect("merged planes");
            push16(&mut out, comp);
            if comp == 1 {
                let h = height as usize;
                let mut rows: Vec<Vec<u8>> = Vec::new();
                for plane in &planes {
                    for y in 0..h {
                        rows.push(packbits_encode_row(
                            &plane[y * width as usize..(y + 1) * width as usize],
                        ));
                    }
                }
                for row in &rows {
                    push16(&mut out, row.len() as u16);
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

    fn solid_plane(w: usize, h: usize, v: u8) -> Vec<u8> {
        vec![v; w * h]
    }

    fn rgb_channels(w: usize, h: usize, rgb: [u8; 3], comp: u16) -> Vec<(i16, Vec<u8>, u16)> {
        vec![
            (0, solid_plane(w, h, rgb[0]), comp),
            (1, solid_plane(w, h, rgb[1]), comp),
            (2, solid_plane(w, h, rgb[2]), comp),
            (-1, solid_plane(w, h, 255), comp),
        ]
    }

    #[test]
    fn two_layer_raw_psd_decodes_order_blend_opacity_and_pixels() {
        let bottom = FixtureLayer {
            name: "Background",
            rect: (0, 0, 4, 2),
            blend: *b"norm",
            opacity: 255,
            visible: true,
            channels: rgb_channels(4, 2, [200, 30, 10], 0),
            mask: None,
            clipping: 0,
        };
        let top = FixtureLayer {
            name: "Tint",
            rect: (1, 0, 3, 2),
            blend: *b"mul ",
            opacity: 128,
            visible: true,
            channels: rgb_channels(2, 2, [10, 220, 90], 0),
            mask: None,
            clipping: 0,
        };
        let bytes = build_psd(
            4,
            2,
            &[bottom, top],
            Some(([0, 0, 0, 0], 0)),
            Some(vec![
                solid_plane(4, 2, 100),
                solid_plane(4, 2, 110),
                solid_plane(4, 2, 120),
            ]),
        );
        let decoded = decode_psd(&bytes).expect("decode");
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.layers.len(), 2);
        assert_eq!(decoded.layers[0].name, "Background");
        assert_eq!(decoded.layers[1].name, "Tint");
        assert_eq!(decoded.layers[1].blend_mode, BM::Multiply);
        assert_eq!(decoded.layers[1].blend_key, *b"mul ");
        assert!((decoded.layers[1].opacity - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!((decoded.layers[1].left, decoded.layers[1].top), (1, 0));
        let tint = decoded.layers[1].image.clone().expect("tint pixels");
        assert_eq!(tint.pixel(0, 0), Some([10, 220, 90, 255]));
        let merged = decoded.merged.expect("merged");
        assert_eq!(merged.pixel(0, 0), Some([100, 110, 120, 255]));

        let import = import_psd(&bytes).expect("import");
        assert_eq!(import.canvas.document.layers.len(), 2);
        assert_eq!(import.canvas.document.layers[0].name, "Background");
        assert_eq!(import.canvas.document.layers[1].name, "Tint");
        assert_eq!(import.canvas.document.layers[1].blend_mode, BM::Multiply);
        let placed = import
            .canvas
            .layer_image(&import.canvas.document.layers[1].id)
            .expect("placed")
            .clone();
        assert_eq!(placed.pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(placed.pixel(1, 0), Some([10, 220, 90, 255]));
        assert_eq!(placed.pixel(3, 1), Some([0, 0, 0, 0]));
    }

    #[test]
    fn rle_layer_and_hidden_layer_decode() {
        let layer = FixtureLayer {
            name: "Hidden RLE",
            rect: (0, 0, 3, 1),
            blend: *b"scrn",
            opacity: 64,
            visible: false,
            channels: vec![
                (0, vec![9, 9, 9], 1),
                (1, vec![8, 8, 8], 1),
                (2, vec![7, 7, 7], 1),
            ],
            mask: None,
            clipping: 0,
        };
        let bytes = build_psd(3, 1, &[layer], None, None);
        let decoded = decode_psd(&bytes).expect("decode rle");
        assert_eq!(decoded.layers.len(), 1);
        assert!(!decoded.layers[0].visible);
        assert_eq!(decoded.layers[0].blend_mode, BM::Screen);
        assert_eq!(
            decoded.layers[0].image.clone().expect("pixels").pixel(2, 0),
            Some([9, 8, 7, 255])
        );
        // Flattened decode composites the (hidden) layer stack via merged section absence.
        let flat = decode_psd_merged(&bytes).expect("flatten hidden-only");
        assert_eq!(flat.pixel(0, 0), Some([0, 0, 0, 0]));
    }

    #[test]
    fn merged_only_psd_imports_as_single_layer() {
        let bytes = build_psd(
            2,
            2,
            &[],
            Some(([0, 0, 0, 0], 1)),
            Some(vec![
                solid_plane(2, 2, 50),
                solid_plane(2, 2, 60),
                solid_plane(2, 2, 70),
            ]),
        );
        let import = import_psd(&bytes).expect("merged-only import");
        assert_eq!(import.canvas.document.layers.len(), 1);
        let img = import
            .canvas
            .layer_image(&import.canvas.document.layers[0].id)
            .expect("merged layer")
            .clone();
        assert_eq!(img.pixel(1, 1), Some([50, 60, 70, 255]));
    }

    #[test]
    fn unsupported_depth_and_mode_error_cleanly() {
        let mut bytes = build_psd(
            1,
            1,
            &[],
            Some(([0, 0, 0, 0], 0)),
            Some(vec![vec![1], vec![2], vec![3]]),
        );
        bytes[22] = 0;
        bytes[23] = 16; // depth
        let err = decode_psd(&bytes).unwrap_err();
        assert!(err.contains("bit depth 16"), "{err}");
        let mut bytes = build_psd(
            1,
            1,
            &[],
            Some(([0, 0, 0, 0], 0)),
            Some(vec![vec![1], vec![2], vec![3]]),
        );
        bytes[24] = 0;
        bytes[25] = 4; // CMYK
        let err = decode_psd(&bytes).unwrap_err();
        assert!(err.contains("colour mode 4"), "{err}");
    }

    #[test]
    fn layer_mask_round_trips_through_canvas() {
        let layer = FixtureLayer {
            name: "Masked",
            rect: (0, 0, 4, 1),
            blend: *b"over",
            opacity: 255,
            visible: true,
            channels: rgb_channels(4, 1, [80, 90, 100], 0),
            mask: Some((0, 0, 4, 1, 255, vec![0, 128, 255, 64], 0)),
            clipping: 0,
        };
        let bytes = build_psd(4, 1, &[layer], None, None);
        let import = import_psd(&bytes).expect("import masked");
        let id = import.canvas.document.layers[0].id.clone();
        assert_eq!(
            import.canvas.layer_mask(&id),
            Some([0u8, 128, 255, 64].as_slice())
        );
        assert_eq!(import.canvas.document.layers[0].blend_mode, BM::Overlay);
        let exported = export_psd_reported(&import.canvas).expect("export masked");
        let again = import_psd(&exported.bytes).expect("reimport masked");
        let id2 = again.canvas.document.layers[0].id.clone();
        assert_eq!(again.canvas.layer_mask(&id2), import.canvas.layer_mask(&id));
    }

    #[test]
    fn export_reimport_round_trip_preserves_stack() -> Result<(), String> {
        let mut doc = PhotoDocument::new("rt", "Round Trip", 4, 3);
        doc.layers[0].opacity = 1.0;
        let mut top = Layer::new_pixel("top", "Top Layer");
        top.opacity = 0.5;
        top.blend_mode = BM::Screen;
        doc.add_layer(top);
        let mut canvas = PhotoCanvas::new(doc)?;
        let bg_id = canvas.document.layers[0].id.clone();
        let top_id = canvas.document.layers[1].id.clone();
        canvas.set_layer_image(&bg_id, RgbaImage::solid(4, 3, [40, 50, 60, 255]).unwrap())?;
        let mut top_img = RgbaImage::transparent(4, 3).unwrap();
        top_img.set_pixel(2, 1, [200, 210, 220, 128]);
        canvas.set_layer_image(&top_id, top_img)?;
        canvas.set_layer_mask(&top_id, vec![255u8; 12])?;
        let exported = export_psd_reported(&canvas).expect("export");
        assert!(exported.warnings.is_empty(), "{:?}", exported.warnings);
        let decoded = decode_psd(&exported.bytes).expect("decode exported");
        assert_eq!(decoded.layers.len(), 2);
        assert_eq!(decoded.layers[0].name, "Background");
        assert_eq!(decoded.layers[1].name, "Top Layer");
        assert_eq!(decoded.layers[1].blend_mode, BM::Screen);
        assert_eq!(decoded.layers[1].blend_key, *b"scrn");
        assert!((decoded.layers[1].opacity - 0.5).abs() < 0.01);
        assert!(decoded.layers[1].mask.is_some());
        let again = import_psd(&exported.bytes).expect("reimport exported");
        assert_eq!(again.canvas.document.layers.len(), 2);
        let again_top = again
            .canvas
            .layer_image(&again.canvas.document.layers[1].id)
            .expect("top again")
            .clone();
        assert_eq!(again_top.pixel(2, 1), Some([200, 210, 220, 128]));
        assert_eq!(again_top.pixel(0, 0), Some([0, 0, 0, 0]));
        // Merged composite equals the composited canvas.
        let merged = decoded.merged.expect("exported merged");
        assert_eq!(merged, canvas.composite().expect("composite"));
        Ok::<(), String>(())
    }

    #[test]
    fn unknown_blend_falls_back_to_normal_with_warning() {
        let layer = FixtureLayer {
            name: "Soft",
            rect: (0, 0, 1, 1),
            blend: *b"sLit",
            opacity: 255,
            visible: true,
            channels: rgb_channels(1, 1, [3, 4, 5], 0),
            mask: None,
            clipping: 1,
        };
        let bytes = build_psd(1, 1, &[layer], None, None);
        let decoded = decode_psd(&bytes).expect("decode soft");
        assert_eq!(decoded.layers[0].blend_mode, BM::Normal);
        assert!(decoded.layers[0].clipping_non_base);
        assert!(decoded
            .warnings
            .iter()
            .any(|w| w.contains("sLit") && w.contains("Normal")));
        assert!(decoded.warnings.iter().any(|w| w.contains("clipped")));
    }
}
