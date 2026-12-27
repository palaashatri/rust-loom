//! Lossless JPEG (ITU-T T.81 SOF3, Huffman, DPCM) decoder subset for DNG
//! Compression=7. One interleaved scan per strip/tile; 1-4 components with
//! unit sampling; predictors 0-7 selected by the SOS Ss field, point
//! transform by Al; optional restart markers (DRI/RSTn). The internal frame
//! geometry may differ from the strip/tile geometry (DNG permits any
//! rearrangement whose total sample count matches); samples are returned in
//! scan order (pixel-major across components).

use std::collections::BTreeMap;

struct HuffTable {
    counts: [u16; 17],
    symbols: Vec<u8>,
    mincode: [i32; 17],
    valptr: [usize; 17],
}

impl HuffTable {
    fn build(counts: [u8; 16], symbols: Vec<u8>) -> Result<Self, String> {
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        if total == 0 || total > 256 || symbols.len() != total {
            return Err(format!(
                "invalid Huffman table ({total} symbols declared, {} supplied)",
                symbols.len()
            ));
        }
        let mut table = Self {
            counts: [0; 17],
            symbols,
            mincode: [-1; 17],
            valptr: [0; 17],
        };
        let mut code: i32 = 0;
        let mut k: usize = 0;
        for len in 1..=16usize {
            table.counts[len] = counts[len - 1] as u16;
            if counts[len - 1] > 0 {
                if code + counts[len - 1] as i32 > (1 << len) {
                    return Err("oversubscribed Huffman table".into());
                }
                table.mincode[len] = code;
                table.valptr[len] = k;
                code += counts[len - 1] as i32;
                k += counts[len - 1] as usize;
            }
            code <<= 1;
        }
        Ok(table)
    }

    fn decode(&self, reader: &mut BitReader) -> Result<u8, String> {
        let mut code: i32 = 0;
        for len in 1..=16usize {
            code = (code << 1) | reader.get_bit()? as i32;
            if self.counts[len] > 0 && code >= self.mincode[len] {
                let idx = self.valptr[len] + (code - self.mincode[len]) as usize;
                if (code - self.mincode[len]) < self.counts[len] as i32 {
                    return Ok(self.symbols[idx]);
                }
            }
        }
        Err("invalid Huffman code in lossless JPEG scan".into())
    }
}

/// MSB-first entropy reader with 0xFF00 unstuffing and marker detection.
struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    nbits: u32,
    marker: Option<u8>,
}

impl<'a> BitReader<'a> {
    fn fill(&mut self) {
        while self.nbits <= 56 && self.marker.is_none() {
            if self.pos >= self.data.len() {
                return;
            }
            let b = self.data[self.pos];
            if b != 0xFF {
                self.acc = (self.acc << 8) | b as u64;
                self.nbits += 8;
                self.pos += 1;
                continue;
            }
            // 0xFF: padding FFs precede the real next byte.
            let mut p = self.pos + 1;
            while p < self.data.len() && self.data[p] == 0xFF {
                p += 1;
            }
            if p >= self.data.len() {
                self.pos = self.data.len();
                return;
            }
            if self.data[p] == 0x00 {
                self.acc = (self.acc << 8) | 0xFF;
                self.nbits += 8;
                self.pos = p + 1;
            } else {
                self.marker = Some(self.data[p]);
                self.pos = p + 1;
                return;
            }
        }
    }

    fn mask(n: u32) -> u64 {
        if n >= 64 {
            u64::MAX
        } else if n == 0 {
            0
        } else {
            (1u64 << n) - 1
        }
    }

    fn get_bit(&mut self) -> Result<u32, String> {
        if self.nbits == 0 {
            self.fill();
        }
        if self.nbits == 0 {
            return Err("truncated lossless JPEG entropy data".into());
        }
        self.nbits -= 1;
        let bit = ((self.acc >> self.nbits) & 1) as u32;
        self.acc &= Self::mask(self.nbits);
        Ok(bit)
    }

    fn get_bits(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        while self.nbits < n && self.marker.is_none() && self.pos < self.data.len() {
            self.fill();
        }
        if self.nbits < n {
            return Err("truncated lossless JPEG entropy data".into());
        }
        self.nbits -= n;
        let v = ((self.acc >> self.nbits) & Self::mask(n)) as u32;
        self.acc &= Self::mask(self.nbits);
        Ok(v)
    }

    /// Byte-aligns and consumes the expected RSTn marker at a restart point.
    fn align_restart(&mut self, expected: u8) -> Result<(), String> {
        let drop = self.nbits % 8;
        self.nbits -= drop;
        self.acc &= Self::mask(self.nbits);
        if self.nbits != 0 {
            return Err("missing restart marker in lossless JPEG scan".into());
        }
        self.fill();
        match self.marker {
            Some(m) if m == 0xD0 + expected => {
                self.marker = None;
                Ok(())
            }
            Some(m) => Err(format!(
                "expected restart marker RST{expected}, found marker 0x{m:02X}"
            )),
            None => Err("truncated lossless JPEG scan at restart boundary".into()),
        }
    }

    /// The marker that terminated the entropy data, loading any prefetched
    /// bytes to find it. `None` means the data ended without a marker.
    fn terminating_marker(&mut self) -> Option<u8> {
        self.fill();
        self.marker
    }
}

fn predict(predictor: u32, a: i64, b: i64, c: i64) -> i64 {
    // T.81 predictors: A=left, B=above, C=above-left.
    match predictor {
        0 => 0,
        1 => a,
        2 => b,
        3 => c,
        4 => a + b - c,
        5 => a + ((b - c) >> 1),
        6 => b + ((a - c) >> 1),
        _ => (a + b) >> 1,
    }
}

struct CompSpec {
    id: u8,
}

fn seg_bytes<'a>(data: &'a [u8], pos: &mut usize, ctx: &str) -> Result<&'a [u8], String> {
    if *pos + 2 > data.len() {
        return Err(format!("truncated marker segment ({ctx})"));
    }
    let len = u16::from_be_bytes([data[*pos], data[*pos + 1]]) as usize;
    if len < 2 || *pos + len > data.len() {
        return Err(format!("invalid marker segment length ({ctx})"));
    }
    let seg = &data[*pos + 2..*pos + len];
    *pos += len;
    Ok(seg)
}

fn next_marker(data: &[u8], pos: &mut usize) -> Result<Option<u8>, String> {
    if *pos >= data.len() {
        return Ok(None);
    }
    if data[*pos] != 0xFF {
        return Err(format!(
            "expected JPEG marker at offset {}, found 0x{:02X}",
            *pos, data[*pos]
        ));
    }
    *pos += 1;
    // Skip any padding 0xFF bytes.
    while *pos < data.len() && data[*pos] == 0xFF {
        *pos += 1;
    }
    if *pos >= data.len() {
        return Ok(None);
    }
    let m = data[*pos];
    *pos += 1;
    if m == 0x00 {
        return Err("stuffed 0xFF byte outside lossless JPEG scan".into());
    }
    Ok(Some(m))
}

/// Decodes one lossless-JPEG stream (one strip/tile) to `expected_samples`
/// sample values. `tiff_bits` is the DNG BitsPerSample the SOF precision
/// must match directly; the point transform only reduces the coded
/// precision (`precision - Pt`) and the decoder rescales by `2^Pt` after
/// reconstruction (T.81 Annex H). `legacy_cat16` selects the pre-1.1 DNG
/// encoding of difference category 16 (magnitude bits stored) instead of
/// the T.81 special case (category 16, no bits, value -32768).
pub(super) fn decode_lossless_jpeg(
    data: &[u8],
    expected_samples: usize,
    tiff_bits: u32,
    ctx: &str,
    legacy_cat16: bool,
) -> Result<Vec<u32>, String> {
    // Frame state, filled by SOF3.
    let mut precision: u32 = 0;
    let mut frame_w: usize = 0;
    let mut frame_h: usize = 0;
    let mut comps: Vec<CompSpec> = Vec::new();
    let mut dc_tables: BTreeMap<u8, HuffTable> = BTreeMap::new();
    let mut restart_interval: usize = 0;
    let mut pos = 0usize;
    loop {
        let marker = next_marker(data, &mut pos)?;
        let Some(marker) = marker else { break };
        match marker {
            0xD8 => {}     // SOI (also tolerates a repeated SOI)
            0xD9 => break, // EOI
            0x01 => {}     // TEM, standalone
            0xC4 => {
                // DHT: one or more tables.
                let seg = seg_bytes(data, &mut pos, "DHT")?;
                let mut p = 0usize;
                while p < seg.len() {
                    if p + 17 > seg.len() {
                        return Err("truncated DHT segment".into());
                    }
                    let class_id = seg[p];
                    let class = class_id >> 4;
                    let id = class_id & 0x0F;
                    if class > 1 {
                        return Err(format!("unsupported Huffman table class {class}"));
                    }
                    let mut counts = [0u8; 16];
                    counts.copy_from_slice(&seg[p + 1..p + 17]);
                    let total: usize = counts.iter().map(|&c| c as usize).sum();
                    if p + 17 + total > seg.len() {
                        return Err("truncated DHT symbol list".into());
                    }
                    let symbols = seg[p + 17..p + 17 + total].to_vec();
                    if class == 0 {
                        dc_tables.insert(id, HuffTable::build(counts, symbols)?);
                    }
                    p += 17 + total;
                }
            }
            0xDD => {
                let seg = seg_bytes(data, &mut pos, "DRI")?;
                if seg.len() != 2 {
                    return Err("invalid DRI segment".into());
                }
                restart_interval = u16::from_be_bytes([seg[0], seg[1]]) as usize;
            }
            0xC3 => {
                // SOF3: lossless frame header.
                let seg = seg_bytes(data, &mut pos, "SOF3")?;
                if seg.len() < 6 {
                    return Err("truncated SOF3 segment".into());
                }
                precision = seg[0] as u32;
                frame_h = u16::from_be_bytes([seg[1], seg[2]]) as usize;
                frame_w = u16::from_be_bytes([seg[3], seg[4]]) as usize;
                let nf = seg[5] as usize;
                if precision == 0 || precision > 16 {
                    return Err(format!("unsupported lossless JPEG precision {precision}"));
                }
                if frame_w == 0 || frame_h == 0 || nf == 0 || nf > 4 {
                    return Err(format!(
                        "invalid lossless JPEG frame {frame_w}x{frame_h}x{nf}"
                    ));
                }
                if seg.len() != 6 + 3 * nf {
                    return Err("SOF3 component count mismatch".into());
                }
                comps.clear();
                for i in 0..nf {
                    let id = seg[6 + 3 * i];
                    let hv = seg[6 + 3 * i + 1];
                    if hv != 0x11 {
                        return Err(format!(
                            "unsupported sampling {hv:#04X} for component {id}; lossless JPEG requires 1x1"
                        ));
                    }
                    comps.push(CompSpec { id });
                }
                let total = (frame_w as u64)
                    .checked_mul(frame_h as u64)
                    .and_then(|v| v.checked_mul(nf as u64))
                    .ok_or("lossless JPEG sample count overflow")?;
                if total != expected_samples as u64 {
                    return Err(format!(
                        "lossless JPEG frame holds {total} samples ({ctx}), expected {expected_samples}"
                    ));
                }
            }
            0xC0 | 0xC1 | 0xC2 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF => {
                return Err(
                    "lossless JPEG (Compression=7) stream uses a non-lossless SOF marker; \
                     baseline/progressive DCT JPEG in DNG is not supported"
                        .into(),
                );
            }
            0xCC => {
                return Err("arithmetic-coded JPEG is not supported".into());
            }
            0xDA => {
                // SOS.
                if comps.is_empty() {
                    return Err("lossless JPEG SOS before SOF3".into());
                }
                let seg = seg_bytes(data, &mut pos, "SOS")?;
                if seg.is_empty() {
                    return Err("truncated SOS segment".into());
                }
                let ns = seg[0] as usize;
                if seg.len() != 1 + 2 * ns + 3 {
                    return Err("SOS component count mismatch".into());
                }
                if ns != comps.len() {
                    return Err(format!(
                        "lossless JPEG scan has {ns} components but frame has {}; \
                         non-interleaved scans are not supported",
                        comps.len()
                    ));
                }
                let mut scan_order: Vec<usize> = Vec::with_capacity(ns);
                let mut scan_tables: Vec<u8> = Vec::with_capacity(ns);
                for i in 0..ns {
                    let cs = seg[1 + 2 * i];
                    let td = seg[1 + 2 * i + 1] >> 4;
                    let idx = comps
                        .iter()
                        .position(|c| c.id == cs)
                        .ok_or_else(|| format!("SOS component {cs} not in SOF3 frame"))?;
                    if scan_order.contains(&idx) {
                        return Err("duplicate component in lossless JPEG scan".into());
                    }
                    if !dc_tables.contains_key(&td) {
                        return Err(format!("missing DC Huffman table {td}"));
                    }
                    scan_order.push(idx);
                    scan_tables.push(td);
                }
                let predictor = seg[1 + 2 * ns] as u32;
                let point_transform = (seg[1 + 2 * ns + 2] & 0x0F) as u32;
                if predictor > 7 {
                    return Err(format!("invalid lossless JPEG predictor {predictor}"));
                }
                if point_transform >= precision {
                    return Err(format!(
                        "lossless JPEG point transform {point_transform} must be below \
                         precision {precision} ({ctx})"
                    ));
                }
                if precision != tiff_bits {
                    return Err(format!(
                        "lossless JPEG precision {precision} \
                         does not match DNG BitsPerSample {tiff_bits} ({ctx})"
                    ));
                }
                let (samples, terminating) = decode_scan(
                    data,
                    pos,
                    &scan_order,
                    &scan_tables,
                    &dc_tables,
                    predictor,
                    point_transform,
                    precision,
                    frame_w,
                    frame_h,
                    restart_interval,
                    legacy_cat16,
                )?;
                if terminating != Some(0xD9) {
                    return Err(match terminating {
                        Some(0xDA) => format!(
                            "lossless JPEG scan terminated by another SOS instead of EOI ({ctx})"
                        ),
                        Some(m) => format!(
                            "lossless JPEG scan terminated by marker 0x{m:02X} instead of EOI ({ctx})"
                        ),
                        None => format!("lossless JPEG scan has no EOI marker ({ctx})"),
                    });
                }
                return finish(samples, expected_samples);
            }
            0xD0..=0xD7 => {
                return Err("restart marker outside lossless JPEG scan".into());
            }
            _ => {
                // APPn/COM/DQT and other length-delimited segments: skip.
                let _ = seg_bytes(data, &mut pos, "segment")?;
            }
        }
    }
    Err("lossless JPEG stream contains no scan".into())
}

fn finish(samples: Vec<u32>, expected: usize) -> Result<Vec<u32>, String> {
    if samples.len() != expected {
        return Err(format!(
            "lossless JPEG produced {} samples, expected {expected}",
            samples.len()
        ));
    }
    Ok(samples)
}

#[allow(clippy::too_many_arguments, clippy::needless_range_loop)]
fn decode_scan(
    data: &[u8],
    start_pos: usize,
    scan_order: &[usize],
    scan_tables: &[u8],
    dc_tables: &BTreeMap<u8, HuffTable>,
    predictor: u32,
    point_transform: u32,
    precision: u32,
    frame_w: usize,
    frame_h: usize,
    restart_interval: usize,
    legacy_cat16: bool,
) -> Result<(Vec<u32>, Option<u8>), String> {
    let nf = scan_order.len();
    // Prediction runs in the reduced domain (coded precision P - Pt, whose
    // midpoint is 2^(P-Pt-1)); reconstructed samples are then rescaled by
    // 2^Pt to the SOF precision width (T.81 Annex H.2). Predictor state
    // below is therefore kept reduced, while `planes` hold output samples.
    let reduced_bits = precision - point_transform;
    let mid: i64 = 1i64 << (reduced_bits - 1);
    let mask: u64 = (1u64 << precision) - 1;
    let reduced_mask: i64 = (1i64 << reduced_bits) - 1;
    let mut planes: Vec<Vec<u32>> = (0..nf).map(|_| vec![0u32; frame_w * frame_h]).collect();
    let mut reader = BitReader {
        data,
        pos: start_pos,
        acc: 0,
        nbits: 0,
        marker: None,
    };
    // Per-scan-component predictor state (frame component order = scan order).
    let (mut left, mut top, mut topleft) = (vec![mid; nf], vec![mid; nf], vec![mid; nf]);
    let (mut resync_x, mut resync_y) = (0usize, 0usize);
    let mut expected_rst: u8 = 0;
    let mut mcu: usize = 0;
    for y in 0..frame_h {
        for slot in 0..nf {
            let v = if y == 0 {
                mid
            } else {
                (planes[slot][(y - 1) * frame_w] as i64) >> point_transform
            };
            left[slot] = v;
            top[slot] = v;
            topleft[slot] = v;
        }
        for x in 0..frame_w {
            if restart_interval > 0 && mcu > 0 && mcu.is_multiple_of(restart_interval) {
                reader.align_restart(expected_rst)?;
                expected_rst = (expected_rst + 1) % 8;
                resync_x = x;
                resync_y = y;
                for slot in 0..nf {
                    left[slot] = mid;
                    top[slot] = mid;
                    topleft[slot] = mid;
                }
            }
            let forced = x == 0 || y == resync_y || (y == resync_y + 1 && x < resync_x);
            let p = if forced { 1 } else { predictor };
            for slot in 0..nf {
                topleft[slot] = top[slot];
                top[slot] = if y == 0 {
                    mid
                } else {
                    (planes[slot][(y - 1) * frame_w + x] as i64) >> point_transform
                };
                let pred = predict(p, left[slot], top[slot], topleft[slot]);
                let table = dc_tables
                    .get(&scan_tables[slot])
                    .ok_or_else(|| "missing DC Huffman table".to_string())?;
                let diff = decode_diff(&mut reader, table, legacy_cat16)?;
                let reduced = (pred + diff) & reduced_mask;
                let sample = ((reduced << point_transform) as u64 & mask) as u32;
                planes[slot][y * frame_w + x] = sample;
                left[slot] = reduced;
            }
            mcu += 1;
        }
    }
    let terminating = reader.terminating_marker();
    let mut out = Vec::with_capacity(frame_w * frame_h * nf);
    for i in 0..frame_w * frame_h {
        for slot in 0..nf {
            out.push(planes[slot][i]);
        }
    }
    Ok((out, terminating))
}

fn decode_diff(
    reader: &mut BitReader,
    table: &HuffTable,
    legacy_cat16: bool,
) -> Result<i64, String> {
    let sss = table.decode(reader)? as u32;
    if sss > 16 {
        return Err(format!(
            "invalid difference category {sss} in lossless JPEG"
        ));
    }
    if sss == 0 {
        return Ok(0);
    }
    if sss == 16 && !legacy_cat16 {
        // T.81 special case: category 16 has the single value -32768 and
        // carries no magnitude bits. (Pre-1.1 DNG writers stored the bits;
        // `legacy_cat16` keeps that reading for those streams.)
        return Ok(-32768);
    }
    let v = reader.get_bits(sss)? as i64;
    Ok(if v < (1i64 << (sss - 1)) {
        v - ((1i64 << sss) - 1)
    } else {
        v
    })
}

#[cfg(test)]
pub(super) mod test_encoder {
    //! Minimal lossless-JPEG encoder used only to synthesize test fixtures:
    //! single component, custom complete DC Huffman table (categories
    //! 0..=16), optional restart interval. Mirrors the decoder's predictor
    //! boundary rules.
    use super::predict;

    struct BitWriter {
        bytes: Vec<u8>,
        acc: u32,
        nbits: u32,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                acc: 0,
                nbits: 0,
            }
        }
        fn push_bits(&mut self, value: u32, n: u32) {
            if n == 0 {
                return;
            }
            self.acc = (self.acc << n) | (value & ((1u32 << n) - 1));
            self.nbits += n;
            while self.nbits >= 8 {
                let byte = ((self.acc >> (self.nbits - 8)) & 0xFF) as u8;
                self.bytes.push(byte);
                if byte == 0xFF {
                    self.bytes.push(0x00);
                }
                self.nbits -= 8;
                self.acc &= (1u32 << self.nbits) - 1;
            }
        }
        fn pad_to_byte(&mut self) {
            if self.nbits > 0 {
                let pad = 8 - self.nbits;
                self.push_bits((1u32 << pad) - 1, pad);
            }
        }
    }

    fn category(diff: i64) -> u32 {
        if diff == 0 {
            0
        } else {
            32 - (diff.unsigned_abs() as u32).leading_zeros()
        }
    }

    /// Encodes `samples` (row-major, `width` per row, precision 8 or 16)
    /// at point transform 0 in modern T.81 form (category 16 carries no
    /// magnitude bits).
    pub(crate) fn encode(
        samples: &[u16],
        width: usize,
        precision: u8,
        predictor: u32,
        restart_interval: u32,
    ) -> Vec<u8> {
        encode_inner(
            samples,
            width,
            precision,
            precision,
            predictor,
            restart_interval,
            0,
            false,
        )
    }

    /// Like [`encode`] but with the pre-1.1 DNG category-16 encoding
    /// (magnitude bits stored), for legacy-mode decoder tests.
    pub(crate) fn encode_legacy_cat16(
        samples: &[u16],
        width: usize,
        precision: u8,
        predictor: u32,
        restart_interval: u32,
    ) -> Vec<u8> {
        encode_inner(
            samples,
            width,
            precision,
            precision,
            predictor,
            restart_interval,
            0,
            true,
        )
    }

    /// Encodes output-precision `samples` (each a multiple of `2^pt`) with
    /// point transform `pt`: samples are right-shifted by `pt` before
    /// prediction, per T.81 Annex H.
    pub(crate) fn encode_point_transform(
        samples: &[u16],
        width: usize,
        precision: u8,
        predictor: u32,
        restart_interval: u32,
        pt: u8,
    ) -> Vec<u8> {
        let reduced: Vec<u16> = samples.iter().map(|s| s >> pt).collect();
        encode_inner(
            &reduced,
            width,
            precision - pt,
            precision,
            predictor,
            restart_interval,
            pt,
            false,
        )
    }

    #[allow(clippy::too_many_arguments, unused_assignments)]
    fn encode_inner(
        samples: &[u16],
        width: usize,
        coded_precision: u8,
        sof_precision: u8,
        predictor: u32,
        restart_interval: u32,
        point_transform: u8,
        legacy_cat16: bool,
    ) -> Vec<u8> {
        let height = samples.len() / width;
        // Canonical codes: categories 0..=14 at length 4, 15/16 at length 5.
        let code_of = |cat: u32| -> (u32, u32) {
            if cat < 15 {
                (cat, 4)
            } else {
                (30 + (cat - 15), 5)
            }
        };
        let mut out: Vec<u8> = Vec::new();
        let seg = |out: &mut Vec<u8>, marker: u8, payload: &[u8]| {
            out.extend_from_slice(&[0xFF, marker]);
            let len = (payload.len() + 2) as u16;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(payload);
        };
        out.extend_from_slice(&[0xFF, 0xD8]); // SOI
        if restart_interval > 0 {
            seg(&mut out, 0xDD, &(restart_interval as u16).to_be_bytes());
        }
        // DHT (DC table 0).
        let mut dht: Vec<u8> = vec![0x00];
        dht.extend_from_slice(&[0, 0, 0, 15, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        dht.extend_from_slice(&(0u8..=16).collect::<Vec<u8>>());
        seg(&mut out, 0xC4, &dht);
        // SOF3 (precision is the output precision; coded precision is
        // `sof_precision - point_transform`).
        let mut sof: Vec<u8> = vec![sof_precision];
        sof.extend_from_slice(&(height as u16).to_be_bytes());
        sof.extend_from_slice(&(width as u16).to_be_bytes());
        sof.extend_from_slice(&[1, 1, 0x11, 0]);
        seg(&mut out, 0xC3, &sof);
        // SOS: Ns=1, Td=0, Ss=predictor, Se=0, AhAl=point_transform.
        seg(
            &mut out,
            0xDA,
            &[1, 1, 0x00, predictor as u8, 0, point_transform],
        );

        let mid: i64 = 1i64 << (coded_precision - 1);
        let (mut left, mut top, mut topleft) = (mid, mid, mid);
        let (mut resync_x, mut resync_y) = (0usize, 0usize);
        let mut rst: u8 = 0;
        let mut mcu: usize = 0;
        let mut writer = BitWriter::new();
        for y in 0..height {
            let v = if y == 0 {
                mid
            } else {
                samples[(y - 1) * width] as i64
            };
            left = v;
            top = v;
            topleft = v;
            for x in 0..width {
                if restart_interval > 0 && mcu > 0 && mcu.is_multiple_of(restart_interval as usize)
                {
                    writer.pad_to_byte();
                    out.extend_from_slice(&writer.bytes);
                    writer.bytes.clear();
                    out.extend_from_slice(&[0xFF, 0xD0 + rst]);
                    rst = (rst + 1) % 8;
                    resync_x = x;
                    resync_y = y;
                    left = mid;
                    top = mid;
                    topleft = mid;
                }
                let forced = x == 0 || y == resync_y || (y == resync_y + 1 && x < resync_x);
                topleft = top;
                top = if y == 0 {
                    mid
                } else {
                    samples[(y - 1) * width + x] as i64
                };
                let pred = predict(if forced { 1 } else { predictor }, left, top, topleft);
                let sample = samples[y * width + x] as i64;
                let diff = sample - pred;
                let cat = category(diff);
                let (code, len) = code_of(cat);
                writer.push_bits(code, len);
                if cat == 16 && !legacy_cat16 {
                    // T.81 special case: the sole category-16 value
                    // (-32768) carries no magnitude bits.
                } else if cat > 0 {
                    let bits_val = if diff > 0 {
                        diff as u32
                    } else {
                        (diff + ((1i64 << cat) - 1)) as u32
                    };
                    writer.push_bits(bits_val, cat);
                }
                left = sample;
                mcu += 1;
            }
        }
        writer.pad_to_byte();
        out.extend_from_slice(&writer.bytes);
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }
}
