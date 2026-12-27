//! Read the small XML pieces used by the XLSX importer and exporter.

use std::collections::BTreeMap;

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::NsReader;

pub(super) const OFFICE_REL_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(super) const STRICT_REL_NS: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

pub(super) struct XmlNode {
    pub(super) namespace: String,
    pub(super) name: String,
    pub(super) attributes: BTreeMap<(String, String), String>,
}

impl XmlNode {
    /// Unqualified attribute by exact local name.
    pub(super) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .get(&(String::new(), name.to_string()))
            .map(String::as_str)
    }

    /// Relationship attribute (`r:id`, `r:embed`, ...) matched by OOXML
    /// relationship namespace URI and local name.
    pub(super) fn rel_attribute(&self, local: &str) -> Option<&str> {
        self.attributes
            .get(&(OFFICE_REL_NS.to_string(), local.to_string()))
            .or_else(|| {
                self.attributes
                    .get(&(STRICT_REL_NS.to_string(), local.to_string()))
            })
            .map(String::as_str)
    }
}

pub(super) fn parse_xml_nodes(path: &str, xml: &str) -> Result<Vec<XmlNode>, String> {
    parse_xml_nodes_filtered(path, xml, None)
}

/// Like [`parse_xml_nodes`] but only materializes nodes whose local
/// name is in `wanted` (all names when `None`). Namespace resolution
/// still runs for every element (undeclared prefixes still error), but
/// unwanted elements cost no string or attribute allocations — the
/// warning scan over a million-row sheet only needs a handful of
/// feature elements, and materializing every row/cell node there cost
/// ~2 KB per cell (#131).
pub(super) fn parse_xml_nodes_filtered(
    path: &str,
    xml: &str,
    wanted: Option<&[&str]>,
) -> Result<Vec<XmlNode>, String> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut nodes = Vec::new();
    loop {
        let (resolved_namespace, event) = reader
            .read_resolved_event()
            .map_err(|error| format!("parse {path}: {error}"))?;
        let start = match event {
            Event::Start(element) | Event::Empty(element) => element,
            Event::Eof => break,
            _ => continue,
        };
        // Undeclared prefixes error even for filtered-out elements
        // (unchanged semantics), but unwanted elements allocate nothing.
        if let ResolveResult::Unknown(prefix) = &resolved_namespace {
            return Err(format!(
                "parse {path}: XML element uses undeclared namespace prefix {}",
                String::from_utf8_lossy(prefix.as_ref())
            ));
        }
        if let Some(wanted) = wanted {
            if !wanted
                .iter()
                .any(|name| start.local_name().as_ref() == name.as_bytes())
            {
                continue;
            }
        }
        let namespace = match resolved_namespace {
            ResolveResult::Bound(namespace) => {
                String::from_utf8_lossy(namespace.as_ref()).into_owned()
            }
            ResolveResult::Unbound => String::new(),
            ResolveResult::Unknown(_) => unreachable!("rejected above"),
        };
        let name = String::from_utf8_lossy(start.local_name().as_ref()).into_owned();
        let mut attributes = BTreeMap::new();
        for attribute in start.attributes().with_checks(false) {
            let attribute = attribute.map_err(|error| format!("parse {path}: {error}"))?;
            let raw_key = attribute.key.as_ref();
            if raw_key == b"xmlns" || raw_key.starts_with(b"xmlns:") {
                continue;
            }
            let local = String::from_utf8_lossy(attribute.key.local_name().as_ref()).into_owned();
            let (attr_ns, _) = reader.resolver().resolve_attribute(attribute.key);
            let ns = match attr_ns {
                ResolveResult::Bound(ns) => String::from_utf8_lossy(ns.as_ref()).into_owned(),
                ResolveResult::Unbound => String::new(),
                ResolveResult::Unknown(p) => {
                    format!("__unknown__:{}", String::from_utf8_lossy(p.as_ref()))
                }
            };
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|error| format!("parse {path}: {error}"))?
                .into_owned();
            attributes.insert((ns, local), value);
        }
        nodes.push(XmlNode {
            namespace,
            name,
            attributes,
        });
    }
    Ok(nodes)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct XmlElement<'a> {
    pub(super) attrs: &'a str,
    pub(super) body: &'a str,
}

pub(super) fn elements<'a>(xml: &'a str, wanted: &str) -> std::vec::IntoIter<XmlElement<'a>> {
    let mut found = Vec::new();
    let mut cursor = 0;
    while let Some((start, end)) = next_tag(xml, cursor) {
        let raw = &xml[start + 1..end];
        if raw.starts_with('/') || raw.starts_with('!') || raw.starts_with('?') {
            cursor = end + 1;
            continue;
        }
        let name_end = raw
            .find(|character: char| character.is_whitespace() || character == '/')
            .unwrap_or(raw.len());
        let raw_name = &raw[..name_end];
        if local_name(raw_name) != wanted {
            cursor = end + 1;
            continue;
        }
        let attrs = raw[name_end..].trim_end_matches('/').trim();
        if raw.trim_end().ends_with('/') {
            found.push(XmlElement { attrs, body: "" });
            cursor = end + 1;
            continue;
        }
        let body_start = end + 1;
        if let Some((close_start, close_end)) = matching_close(xml, body_start, wanted) {
            found.push(XmlElement {
                attrs,
                body: &xml[body_start..close_start],
            });
            cursor = close_end;
        } else {
            found.push(XmlElement {
                attrs,
                body: &xml[body_start..],
            });
            cursor = xml.len();
        }
    }
    found.into_iter()
}

fn matching_close(xml: &str, body_start: usize, wanted: &str) -> Option<(usize, usize)> {
    let mut cursor = body_start;
    let mut depth = 1usize;
    while let Some((start, end)) = next_tag(xml, cursor) {
        let raw = &xml[start + 1..end];
        if let Some(stripped) = raw.strip_prefix('/') {
            let name = stripped.trim();
            if local_name(name) == wanted {
                depth -= 1;
                if depth == 0 {
                    return Some((start, end + 1));
                }
            }
        } else if !raw.starts_with('!') && !raw.starts_with('?') {
            let name_end = raw
                .find(|character: char| character.is_whitespace() || character == '/')
                .unwrap_or(raw.len());
            if local_name(&raw[..name_end]) == wanted && !raw.trim_end().ends_with('/') {
                depth += 1;
            }
        }
        cursor = end + 1;
    }
    None
}

/// The next tag at or after `from`, as the offsets of its `<` and `>`.
/// Comments and CDATA are skipped, and a `>` inside a quoted attribute does
/// not end the tag.
fn next_tag(xml: &str, mut from: usize) -> Option<(usize, usize)> {
    loop {
        let start = from + xml[from..].find('<')?;
        let rest = &xml[start..];
        let skip = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")]
            .into_iter()
            .find(|(open, _)| rest.starts_with(open));
        if let Some((open, close)) = skip {
            from = start + open.len() + rest[open.len()..].find(close)? + close.len();
            continue;
        }
        let mut quote = None;
        for (offset, byte) in rest.bytes().enumerate() {
            match (quote, byte) {
                (None, b'>') => return Some((start, start + offset)),
                (None, b'"' | b'\'') => quote = Some(byte),
                (Some(open), _) if byte == open => quote = None,
                _ => {}
            }
        }
        return None;
    }
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

pub(super) fn contains_element(xml: &str, wanted: &str) -> bool {
    elements(xml, wanted).next().is_some()
}

pub(super) fn rel_prefixes(xml: &str) -> Vec<String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut prefixes = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                for attribute in element.attributes().with_checks(false).flatten() {
                    if let Some(prefix) = attribute.key.as_ref().strip_prefix(b"xmlns:") {
                        if let Ok(value) =
                            attribute.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        {
                            if value == OFFICE_REL_NS || value == STRICT_REL_NS {
                                let prefix = String::from_utf8_lossy(prefix).into_owned();
                                if !prefixes.contains(&prefix) {
                                    prefixes.push(prefix);
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    prefixes
}

pub(super) fn rel_attr(attrs: &str, prefixes: &[String], local: &str) -> Option<String> {
    for prefix in prefixes {
        if let Some(value) = attr(attrs, &format!("{prefix}:{local}")) {
            return Some(value);
        }
    }
    attr(attrs, local)
}

pub(super) fn attr(attrs: &str, wanted: &str) -> Option<String> {
    let mut cursor = 0;
    let bytes = attrs.as_bytes();
    while cursor < bytes.len() {
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            break;
        }
        let key_start = cursor;
        while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() && bytes[cursor] != b'='
        {
            cursor += 1;
        }
        let key = &attrs[key_start..cursor];
        while cursor < bytes.len() && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == b'=')
        {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            break;
        }
        let quote = bytes[cursor];
        if quote != b'"' && quote != b'\'' {
            while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            continue;
        }
        cursor += 1;
        let value_start = cursor;
        while cursor < bytes.len() && bytes[cursor] != quote {
            cursor += 1;
        }
        let value = attrs[value_start..cursor].to_string();
        if key != "xmlns" && !key.starts_with("xmlns:") && key == wanted {
            return Some(value);
        }
        cursor = cursor.saturating_add(1);
    }
    None
}

pub(super) fn xml_escape_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(super) fn xml_escape_attr(value: &str) -> String {
    xml_escape_text(value)
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(super) fn xml_unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut pos = 0;
    while let Some(rel_amp) = value[pos..].find('&') {
        let amp = pos + rel_amp;
        out.push_str(&value[pos..amp]);
        let search_end = value[amp + 1..]
            .find('&')
            .map_or(value.len(), |rel| amp + 1 + rel);
        let segment = &value[amp + 1..search_end];
        if let Some(semi) = segment.find(';') {
            let entity = &segment[..semi];
            let decoded = if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = entity.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match entity {
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "gt" => Some('>'),
                    "lt" => Some('<'),
                    "amp" => Some('&'),
                    _ => None,
                }
            };
            if let Some(ch) = decoded {
                out.push(ch);
                pos = amp + 1 + semi + 1;
                continue;
            }
        }
        out.push('&');
        pos = amp + 1;
    }
    out.push_str(&value[pos..]);
    out
}

#[cfg(test)]
mod tests {
    use super::xml_unescape;

    #[test]
    fn xml_unescape_decodes_numeric_and_named_entities() {
        assert_eq!(xml_unescape("Times&#x20;New&#x20;Roman"), "Times New Roman");
        assert_eq!(xml_unescape("A&#38;B &amp;#x20;"), "A&B &#x20;");
        assert_eq!(xml_unescape("&#0000000000000000000065;"), "A");
        let amps = "&".repeat(50_000);
        assert_eq!(xml_unescape(&amps).len(), 50_000);
        let amps_semi = format!("{};", "&".repeat(50_000));
        assert_eq!(xml_unescape(&amps_semi).len(), 50_001);
    }
}

#[cfg(test)]
mod wave_c3_xml_tests {
    use super::*;

    #[test]
    fn rel_attribute_ignores_xmlns_id_and_supports_renamed_prefix() {
        let xml = r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet xmlns:id="urn:unused" r:id="rId1" name="S1"/></sheets></workbook>"#;
        let nodes = parse_xml_nodes_filtered("xl/workbook.xml", xml, Some(&["sheet"])).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].rel_attribute("id"), Some("rId1"));
        assert_eq!(nodes[0].attribute("id"), None);

        let renamed = r#"<workbook xmlns:rel="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet xmlns:id="urn:unused" rel:id="rId2" name="S2"/></sheets></workbook>"#;
        let prefixes = rel_prefixes(renamed);
        assert_eq!(prefixes, vec!["rel".to_string()]);
        let tag = elements(renamed, "sheet").next().unwrap();
        assert_eq!(
            rel_attr(tag.attrs, &prefixes, "id").as_deref(),
            Some("rId2")
        );
    }
}

#[cfg(test)]
mod scanner_tests {
    use super::*;

    #[test]
    fn comments_cdata_and_quoted_brackets_are_not_markup() {
        let xml = "<!-- > <a>no</a> --><![CDATA[> <a>no</a>]]><a b=\"x>y\">yes</a>";
        let found: Vec<_> = elements(xml, "a").collect();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].attrs, found[0].body), ("b=\"x>y\"", "yes"));
    }
}
