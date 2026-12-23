//! Rewrites PresentationML into the one spelling the importer's scanners read.
//!
//! Comments go, CDATA becomes escaped text, attributes are written
//! ` name="value"`, text containers lose their attributes, line breaks become
//! runs and group transforms are applied to the shapes inside the group.

/// The canonical form of `xml`. Prefixes must already be `p:` / `a:`.
pub(crate) fn canonicalize(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut groups = Groups::default();
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        if let Some((body, after)) = delimited(rest, "<!--", "-->") {
            let _ = body;
            rest = after;
            continue;
        }
        if let Some((body, after)) = delimited(rest, "<![CDATA[", "]]>") {
            out.push_str(
                &body
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;"),
            );
            rest = after;
            continue;
        }
        let Some(end) = tag_end(rest) else {
            break;
        };
        let inner = &rest[1..end];
        rest = &rest[end + 1..];
        if inner.starts_with('?') || inner.starts_with('!') {
            out.push('<');
            out.push_str(inner);
            out.push('>');
            continue;
        }
        if let Some(name) = inner.strip_prefix('/') {
            let name = name.trim();
            groups.close(name);
            // A break was already written as a whole run.
            if name != "a:br" {
                out.push_str(&format!("</{name}>"));
            }
            continue;
        }
        let empty = inner.ends_with('/');
        let inner = inner.strip_suffix('/').unwrap_or(inner).trim_end();
        let name_end = inner
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(inner.len());
        let name = &inner[..name_end];
        if name == "a:br" {
            out.push_str("<a:r><a:t>\n</a:t></a:r>");
            if !empty {
                rest = rest.split_once("</a:br>").map_or("", |(_, after)| after);
            }
            continue;
        }
        let mut attrs = attributes(&inner[name_end..]);
        groups.open(name, empty, &mut attrs);
        out.push('<');
        out.push_str(name);
        if !matches!(name, "a:p" | "a:r" | "a:t") {
            for (key, value) in &attrs {
                out.push_str(&format!(" {key}=\"{}\"", value.replace('"', "&quot;")));
            }
        }
        match (empty, name) {
            (true, "a:p" | "a:t") => out.push_str(&format!("></{name}>")),
            (true, _) => out.push_str("/>"),
            (false, _) => out.push('>'),
        }
    }
    out.push_str(rest);
    out
}

fn delimited<'a>(rest: &'a str, open: &str, close: &str) -> Option<(&'a str, &'a str)> {
    rest.strip_prefix(open)?.split_once(close)
}

/// The offset of the `>` ending the tag at the start of `rest`.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    for (offset, byte) in rest.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(offset),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if byte == open => quote = None,
            _ => {}
        }
    }
    None
}

/// `key="value"` pairs, values left escaped as written.
fn attributes(mut text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Some((key, after)) = text.split_once('=') {
        let after = after.trim_start();
        let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            break;
        };
        let Some((value, rest)) = after[1..].split_once(quote) else {
            break;
        };
        out.push((key.trim().to_string(), value.to_string()));
        text = rest;
    }
    out
}

/// Maps a child coordinate: `value * scale + shift`, per axis.
#[derive(Clone, Copy)]
struct Transform {
    scale: (f64, f64),
    shift: (f64, f64),
}

#[derive(Default)]
struct Groups {
    /// One entry per open `p:grpSp`, already composed with its parents.
    stack: Vec<Option<Transform>>,
    /// Set inside a group's own `p:grpSpPr`: off, ext, chOff, chExt.
    own: Option<[Option<(f64, f64)>; 4]>,
}

impl Groups {
    fn current(&self) -> Option<Transform> {
        self.stack.iter().rev().find_map(|entry| *entry)
    }

    fn open(&mut self, name: &str, empty: bool, attrs: &mut [(String, String)]) {
        if name == "p:grpSp" && !empty {
            self.stack.push(None);
            return;
        }
        if name == "p:grpSpPr" && !empty && !self.stack.is_empty() {
            self.own = Some([None; 4]);
            return;
        }
        let (keys, slot) = match name {
            "a:off" => (("x", "y"), 0),
            "a:ext" => (("cx", "cy"), 1),
            "a:chOff" => (("x", "y"), 2),
            "a:chExt" => (("cx", "cy"), 3),
            _ => return,
        };
        let read = |key: &str| {
            attrs
                .iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| v.parse::<f64>().ok())
        };
        let Some((first, second)) = read(keys.0).zip(read(keys.1)) else {
            return;
        };
        if let Some(own) = self.own.as_mut() {
            own[slot] = Some((first, second));
            return;
        }
        let Some(t) = self.current() else {
            return;
        };
        let size = slot == 1;
        let mapped = (
            first * t.scale.0 + if size { 0.0 } else { t.shift.0 },
            second * t.scale.1 + if size { 0.0 } else { t.shift.1 },
        );
        for (key, value) in attrs.iter_mut() {
            if key == keys.0 {
                *value = format!("{}", mapped.0.round() as i64);
            } else if key == keys.1 {
                *value = format!("{}", mapped.1.round() as i64);
            }
        }
    }

    fn close(&mut self, name: &str) {
        if name == "p:grpSp" {
            self.stack.pop();
        } else if name == "p:grpSpPr" {
            let Some([Some(off), Some(ext), Some(ch_off), Some(ch_ext)]) = self.own.take() else {
                return;
            };
            // The exporter's root group is all zeroes: no transform.
            if ch_ext.0 <= 0.0 || ch_ext.1 <= 0.0 {
                return;
            }
            let outer = self.current().unwrap_or(Transform {
                scale: (1.0, 1.0),
                shift: (0.0, 0.0),
            });
            let scale = (ext.0 / ch_ext.0, ext.1 / ch_ext.1);
            let shift = (off.0 - ch_off.0 * scale.0, off.1 - ch_off.1 * scale.1);
            if let Some(entry) = self.stack.last_mut() {
                *entry = Some(Transform {
                    scale: (outer.scale.0 * scale.0, outer.scale.1 * scale.1),
                    shift: (
                        outer.shift.0 + outer.scale.0 * shift.0,
                        outer.shift.1 + outer.scale.1 * shift.1,
                    ),
                });
            }
        }
    }
}
