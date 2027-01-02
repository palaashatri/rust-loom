//! Text box stories are separate text, not part of the run that anchors them.

use super::namespace;

/// Moves the block content of every `w:txbxContent` out of its host paragraph
/// to just after that paragraph, so it imports as blocks of its own. The
/// `mc:Fallback` copy of a box already read from `mc:Choice` is dropped. A box
/// inside a tracked change stays where it is, so Accept and Reject still cover
/// its text.
pub(super) fn hoist_textbox_stories(xml: &str) -> String {
    if !xml.contains("<w:txbxContent") {
        return xml.to_owned();
    }
    // The body being written, then one buffer per open text box.
    let mut buffers = vec![String::with_capacity(xml.len())];
    // Per open paragraph: its buffer depth and the boxes waiting for its end.
    let mut paragraphs: Vec<(usize, String)> = Vec::new();
    // Per open `mc:AlternateContent`: whether `mc:Choice` held a box.
    let mut alternates: Vec<bool> = Vec::new();
    let (mut tracked, mut fallback) = (0usize, 0usize);
    // Per open box: whether it is a duplicate to discard.
    let mut boxes: Vec<bool> = Vec::new();
    let mut cursor = 0;
    while let Some(relative) = xml[cursor..].find('<') {
        let start = cursor + relative;
        push(&mut buffers, &xml[cursor..start]);
        let special = namespace::special_markup_end(xml, start).ok().flatten();
        let Some(end) = special.or_else(|| Some(namespace::scan_tag_end(xml, start)? + 1)) else {
            cursor = start;
            break;
        };
        let tag = &xml[start..end];
        cursor = end;
        let closing = tag.starts_with("</");
        let self_closing = tag.ends_with("/>");
        let name = tag
            .trim_start_matches(['<', '/'])
            .split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            .next()
            .unwrap_or_default();
        if special.is_none() && !self_closing {
            match name {
                "w:txbxContent" if !closing && tracked == 0 && !paragraphs.is_empty() => {
                    let duplicate = fallback > 0 && alternates.last() == Some(&true);
                    if fallback == 0 {
                        alternates.iter_mut().for_each(|chosen| *chosen = true);
                    }
                    boxes.push(duplicate);
                    buffers.push(String::new());
                    continue;
                }
                "w:txbxContent" if closing && !boxes.is_empty() => {
                    let story = buffers.pop().unwrap_or_default();
                    let duplicate = boxes.pop().unwrap_or_default();
                    // The host is the innermost paragraph outside this box.
                    let host = paragraphs
                        .iter_mut()
                        .rev()
                        .find(|(depth, _)| *depth <= buffers.len());
                    if let (false, Some((_, pending))) = (duplicate, host) {
                        pending.push_str(&story);
                    }
                    continue;
                }
                "w:p" if !closing => paragraphs.push((buffers.len(), String::new())),
                "w:p" => {
                    push(&mut buffers, tag);
                    if let Some((_, pending)) = paragraphs.pop() {
                        push(&mut buffers, &pending);
                    }
                    continue;
                }
                "w:ins" | "w:del" | "w:moveFrom" | "w:moveTo" => {
                    tracked = if closing {
                        tracked.saturating_sub(1)
                    } else {
                        tracked + 1
                    };
                }
                "mc:AlternateContent" if closing => {
                    alternates.pop();
                }
                "mc:AlternateContent" => alternates.push(false),
                "mc:Fallback" if closing => fallback = fallback.saturating_sub(1),
                "mc:Fallback" => fallback += 1,
                _ => {}
            }
        }
        push(&mut buffers, tag);
    }
    push(&mut buffers, &xml[cursor..]);
    // Unclosed boxes keep their text, so the paragraph parser can reject them.
    buffers.concat()
}

fn push(buffers: &mut [String], text: &str) {
    if let Some(buffer) = buffers.last_mut() {
        buffer.push_str(text);
    }
}
