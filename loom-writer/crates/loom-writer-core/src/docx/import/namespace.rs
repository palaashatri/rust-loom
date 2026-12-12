//! Namespace-prefix normalization and import safety bounds for DOCX parts.
//!
//! The importer below matches many elements by their conventional
//! qualified names (`w:p`, `w:val`, `r:id`, …). XML equivalence does not
//! promise those prefixes: a producer may bind the WordprocessingML URI
//! to `wml:` (issue #136) and every literal search then misses. Parts are
//! therefore rewritten once, up front, renaming element and attribute
//! prefixes to the conventional prefix for their *namespace URI* taken
//! from the in-scope `xmlns` bindings. Bindings to any other URI (decoy
//! prefixes included) are left untouched, as are comments, CDATA, text
//! and attribute values.
//!
//! The same module owns the hostile-package bounds (issue #134): the
//! per-entry inflated-size cap applied while the archive is read, and
//! the element nesting-depth bound checked before any recursive tree
//! walk or XML parser sees the part.

use loom_package::zip::{ArchiveLimits, PackageArchive};

use super::super::xml::{MC_NS, R_NS, W_NS};

/// Maximum inflated size of any single DOCX package entry. A crafted
/// 400 MiB `word/document.xml` compressed to ~1 MiB is rejected from its
/// declared size before a single inflated byte is allocated.
pub(super) const MAX_DOCX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum element nesting depth in any imported XML part. Legitimate
/// WordprocessingML nests a few dozen levels (tables in cells in
/// sections); the recursive importer walks are bounded well under this.
pub(super) const MAX_XML_DEPTH: usize = 512;

const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const WP_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const PIC_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const V_NS: &str = "urn:schemas-microsoft-com:vml";
const O_NS: &str = "urn:schemas-microsoft-com:office:office";

fn canonical_prefix(uri: &str) -> Option<&'static str> {
    match uri {
        W_NS => Some("w"),
        R_NS => Some("r"),
        MC_NS => Some("mc"),
        A_NS => Some("a"),
        WP_NS => Some("wp"),
        PIC_NS => Some("pic"),
        V_NS => Some("v"),
        O_NS => Some("o"),
        _ => None,
    }
}

/// Reads a DOCX archive under the import entry-size cap, then returns a
/// copy whose XML parts are prefix-normalized and depth-bounded.
pub(super) fn open_normalized_docx_archive(bytes: &[u8]) -> Result<PackageArchive, String> {
    let limits = ArchiveLimits {
        max_entry_size: MAX_DOCX_ENTRY_BYTES,
        ..ArchiveLimits::default()
    };
    let archive = PackageArchive::from_bytes_with_limits(bytes, limits)
        .map_err(|error| format!("unreadable docx archive: {error}"))?;
    let mut normalized = PackageArchive::new();
    for path in archive.paths() {
        let data = archive.get(path).expect("listed path exists");
        let data = if is_xml_part(path) {
            match std::str::from_utf8(data) {
                Ok(xml) => {
                    validate_nesting_depth(xml, path)?;
                    normalize_xml_prefixes(xml).into_bytes()
                }
                // Non-UTF-8 parts keep their bytes; the consumers that
                // require text reject them with their own errors.
                Err(_) => data.to_vec(),
            }
        } else {
            data.to_vec()
        };
        normalized
            .add(path, data)
            .map_err(|error| format!("unreadable docx archive: {error}"))?;
    }
    Ok(normalized)
}

fn is_xml_part(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".xml") || lower.ends_with(".rels")
}

/// Rejects `xml` when element nesting exceeds [`MAX_XML_DEPTH`]. The scan
/// is iterative and short-circuits at the bound, so hostile depth never
/// reaches a recursive walk or the tree parser.
pub(super) fn validate_nesting_depth(xml: &str, part: &str) -> Result<(), String> {
    let mut depth = 0usize;
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find('<') {
        let start = cursor + relative;
        if let Some(end) = special_markup_end(xml, start) {
            cursor = end;
            continue;
        }
        let Some(tag_end) = scan_tag_end(xml, start) else {
            break;
        };
        let tag = &xml[start..=tag_end];
        if let Some(name) = tag.strip_prefix("</") {
            if name
                .trim_end_matches(['>', ' ', '\t', '\r', '\n'])
                .is_empty()
            {
                return Err(format!("DOCX {part} has malformed XML element nesting"));
            }
            depth = depth
                .checked_sub(1)
                .ok_or_else(|| format!("DOCX {part} has unbalanced XML element nesting"))?;
        } else if !tag.ends_with("/>") {
            depth += 1;
            if depth > MAX_XML_DEPTH {
                return Err(format!(
                    "DOCX {part} XML nesting depth exceeds the {MAX_XML_DEPTH}-element import limit"
                ));
            }
        }
        cursor = tag_end + 1;
    }
    Ok(())
}

/// If the markup at `start` is a comment, CDATA section, processing
/// instruction or other `<!…>`/`<?…>` construct, returns the index just
/// past it. Its content is never renamed or counted.
fn special_markup_end(xml: &str, start: usize) -> Option<usize> {
    let rest = &xml[start..];
    if let Some(stripped) = rest.strip_prefix("<!--") {
        let _ = stripped;
        return rest.find("-->").map(|at| start + at + 3);
    }
    if rest.starts_with("<![CDATA[") {
        return rest.find("]]>").map(|at| start + at + 3);
    }
    if rest.starts_with("<?") {
        return rest.find("?>").map(|at| start + at + 2);
    }
    if rest.starts_with("<!") {
        return rest.find('>').map(|at| start + at + 1);
    }
    None
}

/// Index of the `>` closing the tag that opens at `start`, honoring
/// quoted attribute values (which may themselves contain `>`).
fn scan_tag_end(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut quote: Option<u8> = None;
    let mut at = start + 1;
    while at < bytes.len() {
        match quote {
            Some(active) if bytes[at] == active => quote = None,
            Some(_) => {}
            None if bytes[at] == b'"' || bytes[at] == b'\'' => quote = Some(bytes[at]),
            None if bytes[at] == b'>' => return Some(at),
            None => {}
        }
        at += 1;
    }
    None
}

struct Frame {
    qname: String,
    bindings: Vec<(String, String)>,
}

/// Rewrites element and attribute prefixes in `xml` to the conventional
/// prefix for their bound namespace URI. Well-formed input keeps its
/// infoset; malformed tails are copied verbatim for the real parser to
/// reject. Idempotent on already-canonical input.
pub(super) fn normalize_xml_prefixes(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut frames: Vec<Frame> = Vec::new();
    let mut cursor = 0usize;
    while cursor < xml.len() {
        let Some(relative) = xml[cursor..].find('<') else {
            out.push_str(&xml[cursor..]);
            break;
        };
        let start = cursor + relative;
        out.push_str(&xml[cursor..start]);
        if let Some(end) = special_markup_end(xml, start) {
            out.push_str(&xml[start..end]);
            cursor = end;
            continue;
        }
        let Some(tag_end) = scan_tag_end(xml, start) else {
            out.push_str(&xml[start..]);
            break;
        };
        let tag = &xml[start..=tag_end];
        out.push_str(&rewrite_tag(tag, &mut frames));
        cursor = tag_end + 1;
    }
    out
}

fn lookup<'a>(frames: &'a [Frame], own: &'a [(String, String)], prefix: &str) -> Option<&'a str> {
    own.iter()
        .rev()
        .find(|(bound, _)| bound == prefix)
        .map(|(_, uri)| uri.as_str())
        .or_else(|| {
            frames.iter().rev().find_map(|frame| {
                frame
                    .bindings
                    .iter()
                    .rev()
                    .find(|(bound, _)| bound == prefix)
                    .map(|(_, uri)| uri.as_str())
            })
        })
}

fn renamed_qname(frames: &[Frame], own: &[(String, String)], qname: &str) -> String {
    match qname.split_once(':') {
        Some((prefix, local)) => match lookup(frames, own, prefix).and_then(canonical_prefix) {
            Some(canonical) => format!("{canonical}:{local}"),
            None => qname.to_string(),
        },
        None => match lookup(frames, own, "").and_then(canonical_prefix) {
            Some(canonical) => format!("{canonical}:{qname}"),
            None => qname.to_string(),
        },
    }
}

struct Attribute<'a> {
    leading_ws: &'a str,
    name: &'a str,
    rest: &'a str,
}

fn attribute_value(rest: &str) -> &str {
    let bytes = rest.as_bytes();
    let Some(open) = bytes.iter().position(|b| *b == b'"' || *b == b'\'') else {
        return "";
    };
    let quote = bytes[open];
    let close = rest[open + 1..]
        .find(quote as char)
        .map(|at| open + 1 + at)
        .unwrap_or(rest.len());
    &rest[open + 1..close]
}

fn rewrite_tag(tag: &str, frames: &mut Vec<Frame>) -> String {
    // End tag: rename with the bindings still in scope, then pop.
    if let Some(after_slash) = tag.strip_prefix("</") {
        let name_len = after_slash
            .find(|c: char| c == '>' || c.is_whitespace())
            .unwrap_or(after_slash.len());
        let qname = &after_slash[..name_len];
        let renamed = renamed_qname(frames, &[], qname);
        if let Some(at) = frames.iter().rposition(|frame| frame.qname == qname) {
            frames.truncate(at);
        }
        let mut out = String::with_capacity(tag.len());
        out.push_str("</");
        out.push_str(&renamed);
        out.push_str(&after_slash[name_len..]);
        return out;
    }

    let inner = &tag[1..tag.len() - 1];
    let self_closing = inner.ends_with('/');
    let content = if self_closing {
        &inner[..inner.len() - 1]
    } else {
        inner
    };
    let name_len = content
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(content.len());
    let qname = &content[..name_len];

    // Parse attributes into verbatim segments so renaming a name never
    // disturbs quoting or spacing elsewhere in the tag.
    let mut attributes: Vec<Attribute<'_>> = Vec::new();
    let mut pos = name_len;
    let bytes = content.as_bytes();
    while pos < content.len() {
        let ws_start = pos;
        while pos < content.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= content.len() {
            break;
        }
        let name_start = pos;
        while pos < content.len()
            && !bytes[pos].is_ascii_whitespace()
            && bytes[pos] != b'='
            && bytes[pos] != b'/'
        {
            pos += 1;
        }
        let name = &content[name_start..pos];
        let rest_start = pos;
        while pos < content.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < content.len() && bytes[pos] == b'=' {
            pos += 1;
            while pos < content.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < content.len() && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                let quote = bytes[pos];
                pos += 1;
                while pos < content.len() && bytes[pos] != quote {
                    pos += 1;
                }
                pos = (pos + 1).min(content.len());
            }
        }
        attributes.push(Attribute {
            leading_ws: &content[ws_start..name_start],
            name,
            rest: &content[rest_start..pos],
        });
    }
    let tail = &content[pos..];

    let mut own: Vec<(String, String)> = Vec::new();
    for attribute in &attributes {
        if attribute.name == "xmlns" {
            own.push((String::new(), attribute_value(attribute.rest).to_string()));
        } else if let Some(prefix) = attribute.name.strip_prefix("xmlns:") {
            own.push((
                prefix.to_string(),
                attribute_value(attribute.rest).to_string(),
            ));
        }
    }

    let mut out = String::with_capacity(tag.len());
    out.push('<');
    out.push_str(&renamed_qname(frames, &own, qname));
    // An element named through the default namespace gains the
    // canonical prefix above; it also needs the matching declaration,
    // or the renamed name is an unbound prefix.
    if !qname.contains(':') {
        if let Some(uri) = lookup(frames, &own, "") {
            if let Some(canonical) = canonical_prefix(uri) {
                let declaration = format!("xmlns:{canonical}");
                if !own.iter().any(|(prefix, _)| prefix == canonical) {
                    out.push_str(&format!(" {declaration}=\"{uri}\""));
                }
            }
        }
    }
    let mut seen: Vec<String> = Vec::new();
    for attribute in &attributes {
        let out_name = renamed_attribute_name(frames, &own, attribute.name);
        // Two distinct source prefixes bound to one URI would collide
        // into a duplicate attribute when renamed; the first expanded
        // name wins. Attributes already duplicated in the source keep
        // both spellings so the XML parser still rejects them.
        if out_name != attribute.name && seen.iter().any(|name| name == &out_name) {
            continue;
        }
        seen.push(out_name.clone());
        out.push_str(attribute.leading_ws);
        out.push_str(&out_name);
        out.push_str(attribute.rest);
    }
    out.push_str(tail);
    if self_closing {
        out.push('/');
    }
    out.push('>');

    if !self_closing {
        frames.push(Frame {
            qname: qname.to_string(),
            bindings: own,
        });
    }
    out
}

fn renamed_attribute_name(frames: &[Frame], own: &[(String, String)], name: &str) -> String {
    if name == "xmlns" {
        return name.to_string();
    }
    if let Some(prefix) = name.strip_prefix("xmlns:") {
        return match lookup(frames, own, prefix).and_then(canonical_prefix) {
            Some(canonical) => format!("xmlns:{canonical}"),
            None => name.to_string(),
        };
    }
    match name.split_once(':') {
        Some((prefix, local)) => match lookup(frames, own, prefix).and_then(canonical_prefix) {
            Some(canonical) => format!("{canonical}:{local}"),
            None => name.to_string(),
        },
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renames_prefixes_by_uri_and_leaves_decoys_text_and_comments_alone() {
        let xml = r#"<wml:document xmlns:wml="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:rel="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><!-- <wml:p> --><wml:p><wml:hyperlink rel:id="rId1"><wml:r><wml:t>wml:not-a-tag</wml:t></wml:r></wml:hyperlink><wml:color xmlns:xw="urn:decoy" xw:val="AABBCC" wml:val="112233"/></wml:p></wml:document>"#;
        let out = normalize_xml_prefixes(xml);
        assert!(out.contains("<w:document"), "{out}");
        assert!(out.contains("r:id=\"rId1\""), "{out}");
        assert!(out.contains("xw:val=\"AABBCC\""), "{out}");
        assert!(out.contains("w:val=\"112233\""), "{out}");
        assert!(out.contains("<!-- <wml:p> -->"), "{out}");
        assert!(out.contains("wml:not-a-tag"), "{out}");
        assert_eq!(
            normalize_xml_prefixes(&out),
            out,
            "normalization is idempotent"
        );
    }

    #[test]
    fn default_namespace_gains_the_canonical_prefix() {
        let xml = r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><body><p/></body></document>"#;
        let out = normalize_xml_prefixes(xml);
        assert!(out.contains("<w:document"), "{out}");
        assert!(out.contains("<w:p "), "{out}");
        assert!(out.contains("xmlns:w="), "{out}");
    }

    #[test]
    fn depth_bound_short_circuits_on_deep_nesting() {
        let xml = format!("<w:p>{}</w:p>", "<w:hyperlink>".repeat(600));
        let error = validate_nesting_depth(&xml, "word/document.xml").unwrap_err();
        assert!(error.contains("nesting depth"), "{error}");
    }
}
