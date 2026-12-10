//! DOCX hyperlink export plan: document hyperlink spans become
//! `<w:hyperlink>` elements, with one external relationship per distinct
//! URL (`word/_rels/document.xml.rels`). Bookmark spans write `w:anchor`
//! and need no relationship. Table-cell and header/footer hyperlinks have
//! no span offsets in this plan's caller and stay plain text.

use loom_objects::HyperlinkTarget;

use super::xml;
use crate::WriterDocument;

/// One exported hyperlink span, with its opening element pre-rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Segment {
    pub(super) block_id: u64,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) open_tag: String,
}

/// The hyperlink relationships and spans for one export.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct HyperlinkExport {
    pub(super) segments: Vec<Segment>,
    /// `(rId, url)` pairs in first-use order, for `document.xml.rels`.
    pub(super) rels: Vec<(String, String)>,
}

impl HyperlinkExport {
    pub(super) fn plan(doc: &WriterDocument) -> Self {
        let block_order: std::collections::HashMap<u64, usize> = doc
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.id, index))
            .collect();
        let mut spans: Vec<_> = doc.hyperlinks.spans.iter().collect();
        spans.sort_by_key(|span| {
            (
                block_order
                    .get(&span.block_id)
                    .copied()
                    .unwrap_or(usize::MAX),
                span.start,
                span.end,
            )
        });

        let mut export = Self::default();
        for span in spans {
            let Some(block) = doc.blocks.iter().find(|block| block.id == span.block_id) else {
                continue;
            };
            let text = block.text.as_str();
            if span.start >= span.end
                || span.end > text.len()
                || !text.is_char_boundary(span.start)
                || !text.is_char_boundary(span.end)
            {
                continue;
            }
            let tooltip = span
                .link
                .tooltip
                .as_deref()
                .filter(|tooltip| !tooltip.is_empty())
                .map(xml::attr);
            let open_tag = match &span.link.target {
                HyperlinkTarget::Url(url) => {
                    let rid = export.relation_id(url);
                    hyperlink_open(Some(&rid), None, tooltip)
                }
                HyperlinkTarget::Email(address) => {
                    let url = format!("mailto:{address}");
                    let rid = export.relation_id(&url);
                    hyperlink_open(Some(&rid), None, tooltip)
                }
                HyperlinkTarget::Bookmark(name) => hyperlink_open(None, Some(name), tooltip),
                HyperlinkTarget::Slide(_) | HyperlinkTarget::CellRange(_) => continue,
            };
            export.segments.push(Segment {
                block_id: span.block_id,
                start: span.start,
                end: span.end,
                open_tag,
            });
        }
        export
    }

    fn relation_id(&mut self, url: &str) -> String {
        if let Some((rid, _)) = self.rels.iter().find(|(_, existing)| existing == url) {
            return rid.clone();
        }
        let rid = format!("rIdLink{}", self.rels.len() + 1);
        self.rels.push((rid.clone(), url.to_owned()));
        rid
    }

    /// The segment covering `offset` in `block_id`, if any.
    pub(super) fn segment_at(&self, block_id: u64, offset: usize) -> Option<&Segment> {
        self.segments.iter().find(|segment| {
            segment.block_id == block_id && segment.start <= offset && offset < segment.end
        })
    }
}

fn hyperlink_open(rel_id: Option<&str>, anchor: Option<&str>, tooltip: Option<String>) -> String {
    let mut tag = String::from("<w:hyperlink");
    if let Some(rid) = rel_id {
        tag.push_str(&format!(" r:id=\"{rid}\""));
    }
    if let Some(anchor) = anchor {
        tag.push_str(&format!(" w:anchor=\"{}\"", xml::attr(anchor)));
    }
    if let Some(tooltip) = tooltip {
        tag.push_str(&format!(" w:tooltip=\"{tooltip}\""));
    }
    tag.push('>');
    tag
}
