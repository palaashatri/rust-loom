//! `<w:hyperlink>` elements: the relationship/anchor/tooltip carried by one
//! element, resolved against `word/_rels/document.xml.rels` into a model
//! [`HyperlinkSpan`]. Unsupported schemes (and unresolvable relationships)
//! flatten to their text instead of failing the import.

use std::collections::BTreeMap;

use roxmltree::Node;

use super::super::xml::R_NS;
use super::W_NS;
use crate::hyperlinks::HyperlinkSpan;

/// The destination data on one `<w:hyperlink>` element, before resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LocalHyperlink {
    rel_id: Option<String>,
    anchor: Option<String>,
    tooltip: Option<String>,
}

impl LocalHyperlink {
    pub(super) fn from_node(node: Node<'_, '_>) -> Self {
        Self {
            rel_id: node
                .attribute((R_NS, "id"))
                .or_else(|| node.attribute("r:id"))
                .map(str::to_owned),
            anchor: node.attribute((W_NS, "anchor")).map(str::to_owned),
            tooltip: node.attribute((W_NS, "tooltip")).map(str::to_owned),
        }
    }

    /// The model span for `range` in `block_id`, or `None` when the element
    /// has no resolvable destination the model accepts.
    pub(super) fn resolve(
        &self,
        block_id: u64,
        range: std::ops::Range<usize>,
        rels: &BTreeMap<String, String>,
    ) -> Option<HyperlinkSpan> {
        if let Some(rel_id) = self.rel_id.as_deref() {
            let target = rels.get(rel_id)?;
            let url = match self.anchor.as_deref() {
                Some(anchor) if !target.contains('#') => format!("{target}#{anchor}"),
                _ => target.clone(),
            };
            return HyperlinkSpan::url(block_id, range, &url, self.tooltip.clone()).ok();
        }
        let anchor = self.anchor.as_deref()?;
        let anchor = anchor.strip_prefix('#').unwrap_or(anchor);
        if anchor.is_empty() {
            return None;
        }
        Some(HyperlinkSpan::bookmark(
            block_id,
            range,
            anchor.to_owned(),
            self.tooltip.clone(),
        ))
    }
}

/// Appends `span`, extending the previous span when it is the same link
/// continuing contiguously in the same block (one link split over runs).
pub(super) fn push_span(spans: &mut Vec<HyperlinkSpan>, span: HyperlinkSpan) {
    if let Some(last) = spans.last_mut() {
        if last.block_id == span.block_id && last.end == span.start && last.link == span.link {
            last.end = span.end;
            return;
        }
    }
    spans.push(span);
}
