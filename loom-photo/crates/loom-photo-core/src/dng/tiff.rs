//! TIFF IFD parsing shared by the DNG reader (extracted from `dng.rs`).

use std::collections::BTreeMap;

pub(super) type RawTag = (u16, u32, [u8; 4]); // type, count, inline value/offset field
pub(super) type Ifd = BTreeMap<u16, RawTag>;

fn type_size(ty: u16) -> Option<usize> {
    match ty {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 => Some(4),
        5 | 10 => Some(8),
        12 => Some(8),
        _ => None,
    }
}

fn read_u16(data: &[u8], off: usize, little: bool) -> Option<u16> {
    let b = data.get(off..off + 2)?;
    Some(if little {
        u16::from_le_bytes([b[0], b[1]])
    } else {
        u16::from_be_bytes([b[0], b[1]])
    })
}

fn read_u32(data: &[u8], off: usize, little: bool) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(if little {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    })
}

pub(super) fn tiff_little_endian(data: &[u8]) -> Option<bool> {
    match data.get(0..4) {
        Some(b"II*\0") => Some(true),
        Some(b"MM\0*") => Some(false),
        _ => None,
    }
}

fn parse_ifd(data: &[u8], offset: usize, little: bool) -> Result<Ifd, String> {
    let count =
        read_u16(data, offset, little).ok_or_else(|| "truncated TIFF IFD".to_string())? as usize;
    let mut ifd = Ifd::new();
    for i in 0..count {
        let entry = offset + 2 + i * 12;
        let tag =
            read_u16(data, entry, little).ok_or_else(|| "truncated TIFF IFD entry".to_string())?;
        let ty = read_u16(data, entry + 2, little).unwrap_or(0);
        let cnt = read_u32(data, entry + 4, little).unwrap_or(0);
        let mut field = [0u8; 4];
        if let Some(f) = data.get(entry + 8..entry + 12) {
            field.copy_from_slice(f);
        }
        ifd.insert(tag, (ty, cnt, field));
    }
    Ok(ifd)
}

pub(super) fn tag_bytes(
    data: &[u8],
    little: bool,
    ifd: &Ifd,
    tag: u16,
) -> Result<Option<Vec<u8>>, String> {
    let Some(&(ty, count, field)) = ifd.get(&tag) else {
        return Ok(None);
    };
    let size = type_size(ty).ok_or_else(|| format!("TIFF tag {tag} has unknown type {ty}"))?;
    let total = size
        .checked_mul(count as usize)
        .ok_or_else(|| format!("TIFF tag {tag} size overflow"))?;
    if total <= 4 {
        return Ok(Some(field[..total].to_vec()));
    }
    let off = if little {
        u32::from_le_bytes(field) as usize
    } else {
        u32::from_be_bytes(field) as usize
    };
    let slice = data
        .get(off..off + total)
        .ok_or_else(|| format!("TIFF tag {tag} data overruns file"))?;
    Ok(Some(slice.to_vec()))
}

pub(super) fn tag_values(
    data: &[u8],
    little: bool,
    ifd: &Ifd,
    tag: u16,
) -> Result<Option<Vec<f64>>, String> {
    let Some(bytes) = tag_bytes(data, little, ifd, tag)? else {
        return Ok(None);
    };
    let &(ty, count, _) = ifd.get(&tag).unwrap();
    let count = count as usize;
    let u16s: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            if little {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    let u32s: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            if little {
                u32::from_le_bytes([c[0], c[1], c[2], c[3]])
            } else {
                u32::from_be_bytes([c[0], c[1], c[2], c[3]])
            }
        })
        .collect();
    let out: Vec<f64> = match ty {
        1 | 7 => bytes.iter().take(count).map(|&b| b as f64).collect(),
        2 => vec![0.0; count],
        3 => u16s.iter().map(|&v| v as f64).collect(),
        4 => u32s.iter().map(|&v| v as f64).collect(),
        5 => (0..count)
            .map(|i| {
                let n = f64::from(u32s[i * 2]);
                let d = f64::from(u32s[i * 2 + 1]);
                if d == 0.0 {
                    0.0
                } else {
                    n / d
                }
            })
            .collect(),
        6 => bytes.iter().take(count).map(|&b| b as i8 as f64).collect(),
        8 => u16s.iter().map(|&v| v as i16 as f64).collect(),
        9 => u32s.iter().map(|&v| v as i32 as f64).collect(),
        10 => (0..count)
            .map(|i| {
                let n = f64::from(u32s[i * 2] as i32);
                let d = f64::from(u32s[i * 2 + 1] as i32);
                if d == 0.0 {
                    0.0
                } else {
                    n / d
                }
            })
            .collect(),
        11 => u32s.iter().map(|&v| f64::from(f32::from_bits(v))).collect(),
        12 => (0..count)
            .map(|i| {
                let first = u64::from(u32s[i * 2]);
                let second = u64::from(u32s[i * 2 + 1]);
                let bits = if little {
                    first | (second << 32)
                } else {
                    (first << 32) | second
                };
                f64::from_bits(bits)
            })
            .collect(),
        _ => vec![0.0; count],
    };
    Ok(Some(out))
}

pub(super) fn collect_ifds(data: &[u8], little: bool) -> Result<Vec<Ifd>, String> {
    let first =
        read_u32(data, 4, little).ok_or_else(|| "truncated TIFF header".to_string())? as usize;
    let mut offsets: Vec<usize> = Vec::new();
    let mut visited: Vec<usize> = Vec::new();
    let mut queue = vec![first];
    while let Some(off) = queue.pop() {
        if off == 0 || visited.contains(&off) || visited.len() >= 16 {
            continue;
        }
        visited.push(off);
        let ifd = parse_ifd(data, off, little)?;
        let count = ifd.len();
        let next_off_pos = off + 2 + count * 12;
        let next = read_u32(data, next_off_pos, little).unwrap_or(0) as usize;
        if let Ok(Some(subs)) = tag_values(data, little, &ifd, 330) {
            for s in subs {
                if s > 0.0 {
                    queue.push(s as usize);
                }
            }
        }
        offsets.push(off);
        if next != 0 {
            queue.push(next);
        }
        // Store parsed IFD through a side channel: re-parse on demand below.
        let _ = ifd;
    }
    let mut ifds = Vec::new();
    for off in offsets {
        ifds.push(parse_ifd(data, off, little)?);
    }
    Ok(ifds)
}

pub(super) fn pick_raw_ifd(ifds: &[Ifd]) -> Option<usize> {
    let mut best: Option<(i32, usize)> = None;
    for (idx, ifd) in ifds.iter().enumerate() {
        if !ifd.contains_key(&256) || !ifd.contains_key(&257) {
            continue;
        }
        if !ifd.contains_key(&273) && !ifd.contains_key(&324) {
            continue;
        }
        let mut score = 0;
        if ifd.contains_key(&50706) {
            score += 2;
        }
        if ifd.contains_key(&33422) || ifd.contains_key(&33421) {
            score += 2;
        }
        match best {
            Some((best_score, _)) if score <= best_score => {}
            _ => best = Some((score, idx)),
        }
    }
    best.map(|(_, idx)| idx)
}
