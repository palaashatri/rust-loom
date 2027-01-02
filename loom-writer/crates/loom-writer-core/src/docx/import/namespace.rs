//! Namespace-prefix normalization and import safety bounds for DOCX parts.
//!
//! The importer below matches many elements by their conventional
//! qualified names (`w:p`, `w:val`, `r:id`, …). XML equivalence does not
//! promise those prefixes: a producer may bind the WordprocessingML URI
//! to `wml:` (issue #136) and every literal search then misses. Parts are
//! therefore rewritten once, up front, renaming element and attribute
//! prefixes to the conventional prefix for their *namespace URI* taken
//! from the in-scope `xmlns` bindings. Bindings to any other URI (decoy
//! prefixes included) are left untouched (or relocated to a fresh prefix
//! if they shadow a canonical prefix), as are comments, CDATA, text,
//! and attribute values.
//!
//! The same module owns the hostile-package bounds (issue #134): the
//! per-entry inflated-size cap applied while the archive is read, and
//! the element nesting-depth bound checked before any recursive tree
//! walk or XML parser sees the part.

use loom_package::zip::{ArchiveLimits, PackageArchive};

use super::super::xml::{MC_NS, R_NS, W_NS};

/// Maximum inflated size of any single DOCX package entry.
pub(super) const MAX_DOCX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum element nesting depth in any imported XML part.
pub(super) const MAX_XML_DEPTH: usize = 512;

const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const WP_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const PIC_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const V_NS: &str = "urn:schemas-microsoft-com:vml";
const O_NS: &str = "urn:schemas-microsoft-com:office:office";
const C_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const DC_NS: &str = "http://purl.org/dc/elements/1.1/";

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
        C_NS => Some("c"),
        M_NS => Some("m"),
        DC_NS => Some("dc"),
        _ => None,
    }
}

fn is_canonical_prefix(prefix: &str) -> bool {
    matches!(
        prefix,
        "w" | "r" | "mc" | "a" | "wp" | "pic" | "v" | "o" | "c" | "m" | "dc"
    )
}

/// Reads a DOCX archive under the import entry-size cap, then normalizes
/// its XML parts in place without cloning unchanged media entries.
pub(super) fn open_normalized_docx_archive(bytes: &[u8]) -> Result<PackageArchive, String> {
    let limits = ArchiveLimits {
        max_entry_size: MAX_DOCX_ENTRY_BYTES,
        ..ArchiveLimits::default()
    };
    let mut archive = PackageArchive::from_bytes_with_limits(bytes, limits)
        .map_err(|error| format!("unreadable docx archive: {error}"))?;
    let xml_paths: Vec<String> = archive
        .paths()
        .into_iter()
        .filter(|path| is_xml_part(path))
        .map(str::to_string)
        .collect();
    for path in xml_paths {
        let data = archive.get(&path).expect("listed path exists");
        match std::str::from_utf8(data) {
            Ok(xml) => {
                validate_nesting_depth(xml, &path)?;
                let normalized = normalize_xml_prefixes(xml)?;
                if normalized != xml {
                    archive
                        .replace(&path, normalized.into_bytes())
                        .map_err(|error| format!("unreadable docx archive: {error}"))?;
                }
            }
            Err(_) => {
                if path == "word/document.xml" {
                    return Err("document.xml is not valid UTF-8".to_string());
                }
                let lossy = String::from_utf8_lossy(data);
                validate_nesting_depth(&lossy, &path)?;
            }
        }
    }
    Ok(archive)
}

fn is_xml_part(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".xml") || lower.ends_with(".rels")
}

/// Rejects `xml` when element nesting exceeds [`MAX_XML_DEPTH`].
pub(super) fn validate_nesting_depth(xml: &str, part: &str) -> Result<(), String> {
    let mut depth = 0usize;
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find('<') {
        let start = cursor + relative;
        match special_markup_end(xml, start) {
            Ok(Some(end)) => {
                cursor = end;
                continue;
            }
            Ok(None) => {}
            Err(()) => break,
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
/// instruction or other `<!…>`/`<?…>` construct, returns `Ok(Some(end))`
/// just past it, `Err(())` if unterminated, or `Ok(None)` if not special markup.
pub(super) fn special_markup_end(xml: &str, start: usize) -> Result<Option<usize>, ()> {
    let rest = &xml[start..];
    if let Some(body) = rest.strip_prefix("<!--") {
        return body
            .find("-->")
            .map(|at| Some(start + 4 + at + 3))
            .ok_or(());
    }
    if let Some(body) = rest.strip_prefix("<![CDATA[") {
        return body
            .find("]]>")
            .map(|at| Some(start + 9 + at + 3))
            .ok_or(());
    }
    if let Some(body) = rest.strip_prefix("<?") {
        return body.find("?>").map(|at| Some(start + 2 + at + 2)).ok_or(());
    }
    if let Some(body) = rest.strip_prefix("<!") {
        return body.find('>').map(|at| Some(start + 2 + at + 1)).ok_or(());
    }
    Ok(None)
}

/// Index of the `>` closing the tag that opens at `start`, honoring
/// quoted attribute values (which may themselves contain `>`).
pub(super) fn scan_tag_end(xml: &str, start: usize) -> Option<usize> {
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

struct Binding {
    source_prefix: String,
    uri: String,
    output_prefix: String,
}

struct Frame {
    source_qname: String,
    output_qname: String,
    bindings: Vec<Binding>,
    /// The `xmlns` declarations this element wrote to the output. A
    /// descendant that needs one of them in scope does not repeat it.
    output_xmlns: Vec<String>,
}

/// Rewrites element and attribute prefixes in `xml` to the conventional
/// prefix for their bound namespace URI, and puts the markup in the one form
/// the literal searches expect: no comments, CDATA as escaped text, attributes
/// as ` name="value"`, and empty text elements as start/end pairs.
pub(super) fn normalize_xml_prefixes(xml: &str) -> Result<String, String> {
    let mut out = String::with_capacity(xml.len());
    let mut frames: Vec<Frame> = Vec::new();
    let mut next_reloc_id = 1usize;
    let mut cursor = 0usize;
    let reserved = reserved_relocation_ids(xml);
    while cursor < xml.len() {
        let Some(relative) = xml[cursor..].find('<') else {
            out.push_str(&xml[cursor..]);
            break;
        };
        let start = cursor + relative;
        out.push_str(&xml[cursor..start]);
        match special_markup_end(xml, start) {
            Ok(Some(end)) => {
                let markup = &xml[start..end];
                if let Some(data) = markup
                    .strip_prefix("<![CDATA[")
                    .and_then(|rest| rest.strip_suffix("]]>"))
                {
                    out.push_str(&super::super::xml::text(data));
                } else if !markup.starts_with("<!--") {
                    out.push_str(markup);
                }
                cursor = end;
                continue;
            }
            Ok(None) => {}
            Err(()) => {
                out.push_str(&xml[start..]);
                break;
            }
        }
        let Some(tag_end) = scan_tag_end(xml, start) else {
            out.push_str(&xml[start..]);
            break;
        };
        let tag = &xml[start..=tag_end];
        out.push_str(&rewrite_tag(
            tag,
            &mut frames,
            &mut next_reloc_id,
            &reserved,
        )?);
        cursor = tag_end + 1;
    }
    Ok(out)
}

fn lookup_binding<'a>(
    frames: &'a [Frame],
    own: &'a [Binding],
    prefix: &str,
) -> Option<&'a Binding> {
    own.iter()
        .rev()
        .find(|b| b.source_prefix == prefix)
        .or_else(|| {
            frames.iter().rev().find_map(|frame| {
                frame
                    .bindings
                    .iter()
                    .rev()
                    .find(|b| b.source_prefix == prefix)
            })
        })
}

/// The relocation numbers `N` for which `loom_ns_N` occurs somewhere in
/// `xml`, counting a number that is only a leading part of a longer digit
/// run (`loom_ns_12` occupies `1` and `12`), matching a substring search.
/// Collected once per part: searching the whole part for every relocated
/// prefix was quadratic on a part that shadows a prefix on each element.
fn reserved_relocation_ids(xml: &str) -> std::collections::HashSet<usize> {
    const MARK: &str = "loom_ns_";
    // Candidates count up from 1 and never start with `0`; 19 digits is
    // beyond any part that could be imported.
    const MAX_DIGITS: usize = 19;
    let mut reserved = std::collections::HashSet::new();
    let mut rest = xml;
    while let Some(at) = rest.find(MARK) {
        let after = &rest[at + MARK.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let run = &after.as_bytes()[..digits];
        if run.first().is_some_and(|byte| *byte != b'0') {
            let mut value = 0usize;
            for byte in run.iter().take(MAX_DIGITS) {
                value = value
                    .saturating_mul(10)
                    .saturating_add(usize::from(byte - b'0'));
                reserved.insert(value);
            }
        }
        rest = &after[digits..];
    }
    reserved
}

fn fresh_relocated_prefix(
    frames: &[Frame],
    own: &[Binding],
    next_reloc_id: &mut usize,
    reserved: &std::collections::HashSet<usize>,
) -> String {
    loop {
        let id = *next_reloc_id;
        let candidate = format!("loom_ns_{id}");
        *next_reloc_id += 1;
        let used_in_frames = frames.iter().any(|f| {
            f.bindings
                .iter()
                .any(|b| b.output_prefix == candidate || b.source_prefix == candidate)
        });
        let used_in_own = own
            .iter()
            .any(|b| b.output_prefix == candidate || b.source_prefix == candidate);
        if !used_in_frames && !used_in_own && !reserved.contains(&id) {
            return candidate;
        }
    }
}

fn renamed_qname(frames: &[Frame], own: &[Binding], qname: &str) -> String {
    match qname.split_once(':') {
        Some((prefix, local)) => match lookup_binding(frames, own, prefix) {
            Some(binding) if !binding.output_prefix.is_empty() => {
                format!("{}:{local}", binding.output_prefix)
            }
            _ => qname.to_string(),
        },
        None => match lookup_binding(frames, own, "") {
            Some(binding) if !binding.output_prefix.is_empty() => {
                format!("{}:{qname}", binding.output_prefix)
            }
            _ => qname.to_string(),
        },
    }
}

struct Attribute<'a> {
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

fn rewrite_ignorable_rest(rest: &str, frames: &[Frame], own: &[Binding]) -> String {
    let bytes = rest.as_bytes();
    let Some(open) = bytes.iter().position(|b| *b == b'"' || *b == b'\'') else {
        return rest.to_string();
    };
    let quote = bytes[open];
    let Some(rel_close) = rest[open + 1..].find(quote as char) else {
        return rest.to_string();
    };
    let close = open + 1 + rel_close;
    let val = &rest[open + 1..close];
    let remapped: Vec<String> = val
        .split_whitespace()
        .map(|tok| match lookup_binding(frames, own, tok) {
            Some(b) if !b.output_prefix.is_empty() => b.output_prefix.clone(),
            _ => tok.to_string(),
        })
        .collect();
    format!("{}{}{}", &rest[..=open], remapped.join(" "), &rest[close..])
}

fn rewrite_tag(
    tag: &str,
    frames: &mut Vec<Frame>,
    next_reloc_id: &mut usize,
    reserved: &std::collections::HashSet<usize>,
) -> Result<String, String> {
    if let Some(after_slash) = tag.strip_prefix("</") {
        let name_len = after_slash
            .find(|c: char| c == '>' || c.is_whitespace())
            .unwrap_or(after_slash.len());
        let qname = &after_slash[..name_len];
        let renamed = if let Some(at) = frames.iter().rposition(|frame| frame.source_qname == qname)
        {
            let output_qname = frames[at].output_qname.clone();
            frames.truncate(at);
            output_qname
        } else {
            renamed_qname(frames, &[], qname)
        };
        let mut out = String::with_capacity(tag.len());
        out.push_str("</");
        out.push_str(&renamed);
        out.push_str(&after_slash[name_len..]);
        return Ok(out);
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
        if name.is_empty() || pos == name_start || pos == ws_start {
            return Err(format!("malformed DOCX XML attribute in <{qname}>"));
        }
        attributes.push(Attribute {
            name,
            rest: &content[rest_start..pos],
        });
    }
    let tail = &content[pos..];

    let mut own: Vec<Binding> = Vec::new();
    for attribute in &attributes {
        if attribute.name == "xmlns" {
            let uri = attribute_value(attribute.rest).to_string();
            let output_prefix = canonical_prefix(&uri).unwrap_or("").to_string();
            own.push(Binding {
                source_prefix: String::new(),
                uri,
                output_prefix,
            });
        } else if let Some(prefix) = attribute.name.strip_prefix("xmlns:") {
            let uri = attribute_value(attribute.rest).to_string();
            let output_prefix = if let Some(canon) = canonical_prefix(&uri) {
                canon.to_string()
            } else if is_canonical_prefix(prefix) {
                fresh_relocated_prefix(frames, &own, next_reloc_id, reserved)
            } else {
                prefix.to_string()
            };
            own.push(Binding {
                source_prefix: prefix.to_string(),
                uri,
                output_prefix,
            });
        }
    }

    let output_qname = renamed_qname(frames, &own, qname);
    let mut out = String::with_capacity(tag.len());
    out.push('<');
    out.push_str(&output_qname);

    let mut seen_source_names: Vec<&str> = Vec::new();
    let mut seen_output_xmlns: Vec<String> = Vec::new();

    // The element that introduces a default namespace needs the canonical
    // declaration added, prefixed or not: its descendants inherit it, and they are
    // renamed to the canonical prefix.
    if own.iter().any(|b| b.source_prefix.is_empty()) {
        if let Some(binding) = lookup_binding(frames, &own, "") {
            if let Some(canonical) = canonical_prefix(&binding.uri) {
                let declaration = format!("xmlns:{canonical}");
                if !own
                    .iter()
                    .any(|b| !b.source_prefix.is_empty() && b.output_prefix == canonical)
                    && !frames
                        .iter()
                        .any(|frame| frame.output_xmlns.contains(&declaration))
                {
                    out.push_str(&format!(" {declaration}=\"{}\"", binding.uri));
                    seen_output_xmlns.push(declaration);
                }
            }
        }
    }

    for attribute in &attributes {
        let out_name = renamed_attribute_name(frames, &own, attribute.name);
        let is_xmlns = attribute.name == "xmlns" || attribute.name.starts_with("xmlns:");
        let already_in_source = seen_source_names.contains(&attribute.name);
        if is_xmlns && !already_in_source && seen_output_xmlns.contains(&out_name) {
            continue;
        }
        seen_source_names.push(attribute.name);
        if is_xmlns {
            seen_output_xmlns.push(out_name.clone());
        }
        out.push(' ');
        out.push_str(&out_name);
        let rest = if out_name == "mc:Ignorable" {
            rewrite_ignorable_rest(attribute.rest, frames, &own)
        } else {
            attribute.rest.to_string()
        };
        if rest.contains(['"', '\'']) {
            out.push_str("=\"");
            out.push_str(&attribute_value(&rest).replace('"', "&quot;"));
            out.push('"');
        } else {
            out.push_str(&rest);
        }
    }
    out.push_str(tail.trim_end());
    if self_closing {
        if matches!(output_qname.as_str(), "w:t" | "w:delText" | "w:instrText") {
            out.push_str("></");
            out.push_str(&output_qname);
        } else {
            out.push('/');
        }
    }
    out.push('>');

    if !self_closing {
        frames.push(Frame {
            source_qname: qname.to_string(),
            output_qname,
            bindings: own,
            output_xmlns: seen_output_xmlns,
        });
    }
    Ok(out)
}

fn renamed_attribute_name(frames: &[Frame], own: &[Binding], name: &str) -> String {
    if name == "xmlns" {
        return name.to_string();
    }
    if let Some(prefix) = name.strip_prefix("xmlns:") {
        return match lookup_binding(frames, own, prefix) {
            Some(binding) if !binding.output_prefix.is_empty() => {
                format!("xmlns:{}", binding.output_prefix)
            }
            _ => name.to_string(),
        };
    }
    match name.split_once(':') {
        Some((prefix, local)) => match lookup_binding(frames, own, prefix) {
            Some(binding) if !binding.output_prefix.is_empty() => {
                format!("{}:{local}", binding.output_prefix)
            }
            _ => name.to_string(),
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
        let out = normalize_xml_prefixes(xml).unwrap();
        assert!(out.contains("<w:document"), "{out}");
        assert!(out.contains("r:id=\"rId1\""), "{out}");
        assert!(out.contains("xw:val=\"AABBCC\""), "{out}");
        assert!(out.contains("w:val=\"112233\""), "{out}");
        assert!(!out.contains("<!--"), "{out}");
        assert!(out.contains("wml:not-a-tag"), "{out}");
        assert_eq!(
            normalize_xml_prefixes(&out).unwrap(),
            out,
            "normalization is idempotent"
        );
    }

    #[test]
    fn a_prefixed_element_that_introduces_a_default_namespace_declares_the_canonical_prefix() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:drawing xmlns="http://schemas.openxmlformats.org/drawingml/2006/main"><graphic/></w:drawing></w:document>"#;
        let out = normalize_xml_prefixes(xml).unwrap();
        assert!(out.contains("<a:graphic"), "{out}");
        assert!(
            out.contains("xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\""),
            "{out}"
        );
        roxmltree::Document::parse(&out).expect("every prefix is declared in scope");
    }

    #[test]
    fn default_namespace_gains_the_canonical_prefix() {
        let xml = r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><body><p/></body></document>"#;
        let out = normalize_xml_prefixes(xml).unwrap();
        assert!(out.contains("<w:document"), "{out}");
        assert!(out.contains("<w:p/>"), "{out}");
        assert!(out.contains("xmlns:w="), "{out}");
    }

    #[test]
    fn a_default_namespace_is_redeclared_once_not_on_every_element() {
        let xml = format!(r#"<document xmlns="{W_NS}"><body><p/><p/></body></document>"#);
        let out = normalize_xml_prefixes(&xml).unwrap();
        assert_eq!(out.matches("xmlns:w=").count(), 1, "{out}");
        assert!(roxmltree::Document::parse(&out).is_ok(), "{out}");
    }

    #[test]
    fn depth_bound_short_circuits_on_deep_nesting() {
        let xml = format!("<w:p>{}</w:p>", "<w:hyperlink>".repeat(600));
        let error = validate_nesting_depth(&xml, "word/document.xml").unwrap_err();
        assert!(error.contains("nesting depth"), "{error}");
    }

    #[test]
    fn rejects_malformed_attribute_without_looping() {
        assert!(normalize_xml_prefixes("<w:p//>").is_err());
        assert!(normalize_xml_prefixes("<w:p / a=\"1\">").is_err());
    }

    #[test]
    fn relocates_shadowed_canonical_prefix_and_dedups_alias_declarations() {
        let xml = format!(
            r#"<alias:document xmlns:alias="{W_NS}" xmlns:w="urn:ext"><alias:p w:attr="1"><w:ext/></alias:p></alias:document>"#
        );
        let out = normalize_xml_prefixes(&xml).unwrap();
        let doc = roxmltree::Document::parse(&out).unwrap();
        let root = doc.root_element();
        assert_eq!(root.tag_name().namespace(), Some(W_NS));
        let ext = root
            .descendants()
            .find(|n| n.tag_name().name() == "ext")
            .unwrap();
        assert_eq!(ext.tag_name().namespace(), Some("urn:ext"));
        assert_eq!(normalize_xml_prefixes(&out).unwrap(), out);

        let dup_alias = format!(
            r#"<alias:document xmlns:alias="{W_NS}" xmlns:w="{W_NS}"><alias:p/></alias:document>"#
        );
        let out_dup = normalize_xml_prefixes(&dup_alias).unwrap();
        assert!(roxmltree::Document::parse(&out_dup).is_ok(), "{out_dup}");
    }
}
