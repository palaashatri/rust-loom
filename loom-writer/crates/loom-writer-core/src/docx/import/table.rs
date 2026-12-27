use super::*;

/// Import budgets for one table (issue #134): a crafted
/// `w:gridSpan w:val="2147483647"` must fail cleanly instead of
/// allocating billions of placeholder cells. The column cap bounds one
/// row's placement; the cell cap bounds the grid that
/// `Table::new(rows, columns)` allocates.
pub(super) const MAX_TABLE_COLUMNS: usize = 1024;
pub(super) const MAX_TABLE_CELLS: usize = 1_000_000;

/// End (exclusive) of the element `name` opening at `start`, counting nested
/// elements of the same name: a table inside a cell has its own rows and cells.
fn matching_close(xml: &str, start: usize, name: &str) -> Option<usize> {
    let close = format!("</{name}>");
    let mut depth = 0usize;
    let mut cursor = start;
    // The next opening and closing tags at or after the cursor. Each is searched
    // for again only once the cursor has passed it, so a run of self-closing
    // elements does not rescan the same distant closing tag every time.
    let mut next_open: Option<Option<usize>> = None;
    let mut next_close: Option<usize> = None;
    loop {
        let open_at = match next_open {
            Some(Some(open)) if open >= cursor => Some(open),
            Some(None) => None,
            _ => {
                let found = find_tag_start(&xml[cursor..], name).map(|at| cursor + at);
                next_open = Some(found);
                found
            }
        };
        let close_at = match next_close {
            Some(close) if close >= cursor => close,
            _ => {
                let close = xml[cursor..].find(&close).map(|at| cursor + at)?;
                next_close = Some(close);
                close
            }
        };
        match open_at {
            Some(open) if open < close_at => {
                let end = open + xml[open..].find('>')?;
                if !xml[open..=end].ends_with("/>") {
                    depth += 1;
                }
                cursor = end + 1;
            }
            _ => {
                depth = depth.checked_sub(1)?;
                cursor = close_at + close.len();
                if depth == 0 {
                    return Some(cursor);
                }
            }
        }
    }
}

type ParsedTable = (
    RichBlock,
    usize,
    Vec<FootnoteReference>,
    Vec<RevisionRecord>,
);

/// Parses a table w:tbl element.
pub(super) fn parse_table(
    xml: &str,
    start: usize,
    id: u64,
    root_tag: &str,
) -> Result<Option<ParsedTable>, String> {
    let Some(next_cursor) = matching_close(xml, start, "w:tbl") else {
        return Ok(None);
    };
    let tbl_xml = &xml[start..next_cursor];
    let mut rows: Vec<Vec<Vec<TextRun>>> = Vec::new();
    let mut row_references: Vec<Vec<Vec<LocalFootnoteReference>>> = Vec::new();
    let mut row_revisions: Vec<Vec<Vec<RevisionRecord>>> = Vec::new();
    // Merged-cell origins as `(row, column, row_span, column_span)`, the
    // same shape export writes back out as `w:gridSpan`/`w:vMerge`.
    let mut merges: Vec<(usize, usize, usize, usize)> = Vec::new();
    let grid_columns = live_grid_columns(tbl_xml);
    if grid_columns > MAX_TABLE_COLUMNS {
        return Err(format!(
            "DOCX table exceeds the {MAX_TABLE_COLUMNS}-column import limit"
        ));
    }
    let mut max_columns = grid_columns;
    let mut header_row = false;
    let mut tr_cursor = 0usize;

    while let Some(tr_rel) = find_tag_start(&tbl_xml[tr_cursor..], "w:tr") {
        let tr_start = tr_cursor + tr_rel;
        let Some(tr_end) = matching_close(tbl_xml, tr_start, "w:tr") else {
            break;
        };
        let tr_xml = &tbl_xml[tr_start..tr_end];
        tr_cursor = tr_end;

        if live_row_has_tbl_header(tr_xml) {
            header_row = true;
        }

        let row_index = rows.len();
        let mut grid_col = 0usize;
        let mut row_cells: Vec<Vec<TextRun>> = Vec::new();
        let mut row_cell_references: Vec<Vec<LocalFootnoteReference>> = Vec::new();
        let mut row_cell_revisions: Vec<Vec<RevisionRecord>> = Vec::new();
        let mut tc_cursor = 0usize;
        while let Some(tc_rel) = find_tag_start(&tr_xml[tc_cursor..], "w:tc") {
            let tc_start = tc_cursor + tc_rel;
            let Some(tc_end) = matching_close(tr_xml, tc_start, "w:tc") else {
                break;
            };
            let tc_xml = &tr_xml[tc_start..tc_end];
            tc_cursor = tc_end;

            let mut cell_runs = Vec::new();
            let mut cell_references = Vec::new();
            let mut cell_revisions = Vec::new();
            let mut p_cursor = 0usize;
            while let Some(p_rel) = find_tag_start(&tc_xml[p_cursor..], "w:p") {
                let p_start = p_cursor + p_rel;
                let mut paragraph_references = Vec::new();
                let mut paragraph_revisions = Vec::new();
                let mut paragraph_formats = Vec::new();
                let mut paragraph_comments = Vec::new();
                // Cell hyperlinks stay flattened: cells are parsed without
                // the package archive, so rels cannot resolve here.
                let mut paragraph_hyperlinks = Vec::new();
                if let Some((block_opt, next_p)) = parse_paragraph(
                    tc_xml,
                    p_start,
                    0,
                    None,
                    &std::collections::BTreeMap::new(),
                    root_tag,
                    super::ParagraphOutput {
                        footnotes: &mut paragraph_references,
                        revisions: &mut paragraph_revisions,
                        paragraph_formats: &mut paragraph_formats,
                        comment_anchors: &mut paragraph_comments,
                        hyperlinks: &mut paragraph_hyperlinks,
                        extract_objects: false,
                    },
                )? {
                    if !paragraph_comments.is_empty() {
                        return Err(
                            "DOCX comments anchored to table cells are not supported".into()
                        );
                    }
                    if !paragraph_formats.is_empty() {
                        return Err(
                            "DOCX paragraph-format revisions in table cells are not supported"
                                .into(),
                        );
                    }
                    if paragraph_revisions.iter().any(|revision| {
                        revision.boundary_kind == crate::RevisionBoundaryKind::ParagraphMark
                    }) {
                        return Err(
                            "DOCX paragraph-mark revisions in table cells are not supported".into(),
                        );
                    }
                    if let Some(block) = block_opt {
                        // Cell paragraph spacing/indents (LibreOffice and
                        // Word write them on nearly every table paragraph)
                        // have no per-cell model: the cell's text and run
                        // styles import, the spacing is dropped, and
                        // `inspect_docx_unsupported` warns. Rejecting the
                        // document here lost every table in the file.
                        let mut offset: usize =
                            cell_runs.iter().map(|run: &TextRun| run.text.len()).sum();
                        if !cell_runs.is_empty() {
                            cell_runs.push(TextRun::plain(" "));
                            offset += 1;
                        }
                        for mut revision in paragraph_revisions {
                            revision.anchor.start += offset;
                            revision.anchor.end += offset;
                            cell_revisions.push(revision);
                        }
                        cell_references.extend(paragraph_references.into_iter().map(|reference| {
                            LocalFootnoteReference {
                                ooxml_id: reference.ooxml_id,
                                offset: offset + reference.offset,
                            }
                        }));
                        cell_runs.extend(paragraph_text_runs(&block));
                    }
                    p_cursor = next_p;
                } else {
                    break;
                }
            }

            // Placement on the table grid: `w:gridSpan` advances more than
            // one column, a `w:vMerge` continuation belongs to the origin
            // above it, and a producer that omits a continuation cell
            // entirely (some do) leaves its column to be skipped.
            let (grid_span, v_merge) = live_cell_layout(tc_xml);
            if grid_span > MAX_TABLE_COLUMNS {
                return Err(format!(
                    "DOCX table cell gridSpan {grid_span} exceeds the {MAX_TABLE_COLUMNS}-column import limit"
                ));
            }
            if v_merge != VMerge::Continue {
                while merges
                    .iter()
                    .any(|&(origin_row, origin_col, row_span, col_span)| {
                        row_index > origin_row
                            && row_index < origin_row + row_span
                            && grid_col >= origin_col
                            && grid_col < origin_col + col_span
                    })
                {
                    grid_col += 1;
                }
            }
            let column = grid_col;
            if column + grid_span > MAX_TABLE_COLUMNS {
                return Err(format!(
                    "DOCX table exceeds the {MAX_TABLE_COLUMNS}-column import limit"
                ));
            }
            let prospective_cols = max_columns.max(column + grid_span);
            if (rows.len() + 1).saturating_mul(prospective_cols) > MAX_TABLE_CELLS {
                return Err(format!(
                    "DOCX table exceeds the {MAX_TABLE_CELLS}-cell import limit"
                ));
            }
            while row_cells.len() < column + grid_span {
                row_cells.push(Vec::new());
                row_cell_references.push(Vec::new());
                row_cell_revisions.push(Vec::new());
            }
            row_cells[column] = if cell_references.is_empty() {
                trim_text_runs(cell_runs)
            } else {
                cell_runs
            };
            row_cell_references[column] = cell_references;
            row_cell_revisions[column] = cell_revisions;
            match v_merge {
                VMerge::Continue => {
                    if let Some(origin) = merges.iter_mut().rev().find(|origin| {
                        origin.0 < row_index
                            && column >= origin.1
                            && column < origin.1 + origin.3
                            && origin.0 + origin.2 >= row_index.saturating_sub(1)
                    }) {
                        origin.2 = origin.2.max(row_index - origin.0 + 1);
                    } else if grid_span > 1 {
                        merges.push((row_index, column, 1, grid_span));
                    }
                }
                VMerge::Restart => merges.push((row_index, column, 1, grid_span)),
                VMerge::None if grid_span > 1 => merges.push((row_index, column, 1, grid_span)),
                VMerge::None => {}
            }
            grid_col = column + grid_span;
        }

        if !row_cells.is_empty() {
            max_columns = max_columns.max(row_cells.len());
            rows.push(row_cells);
            row_references.push(row_cell_references);
            row_revisions.push(row_cell_revisions);
        }
    }

    if rows.is_empty() {
        return Ok(None);
    }

    let columns = rows
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(0)
        .max(grid_columns)
        .max(
            merges
                .iter()
                .map(|&(_, column, _, col_span)| column + col_span)
                .max()
                .unwrap_or(0),
        )
        .max(1);
    // Checked before any row is widened to `columns` or the table grid
    // is allocated: the declared grid itself is untrusted input.
    if columns > MAX_TABLE_COLUMNS {
        return Err(format!(
            "DOCX table exceeds the {MAX_TABLE_COLUMNS}-column import limit"
        ));
    }
    if rows.len().saturating_mul(columns) > MAX_TABLE_CELLS {
        return Err(format!(
            "DOCX table exceeds the {MAX_TABLE_CELLS}-cell import limit"
        ));
    }
    for row in rows.iter_mut() {
        row.resize_with(columns, Vec::new);
    }
    for row in row_references.iter_mut() {
        row.resize_with(columns, Vec::new);
    }
    for row in row_revisions.iter_mut() {
        row.resize_with(columns, Vec::new);
    }
    let mut table = loom_objects::Table::new(rows.len(), columns);
    table.id = format!("tbl-{id}");
    table.header_row = header_row;
    for (row, cells) in rows.iter().enumerate() {
        for (column, runs) in cells.iter().enumerate() {
            if runs.is_empty() {
                table.set_cell_text(row, column, "");
            } else {
                table.set_cell_rich_text(row, column, runs.clone());
            }
        }
    }
    // Rebuild the merges export writes: covered slots stay in the grid as
    // empty cells. `merge_cells` folds any text a producer left in a
    // covered cell into the origin, so no cell text is lost.
    for &(row, column, row_span, col_span) in &merges {
        if (row_span <= 1 && col_span <= 1) || table.is_covered(row, column) {
            continue;
        }
        let row_span = row_span.min(table.row_count().saturating_sub(row));
        let col_span = col_span.min(table.col_count().saturating_sub(column));
        if row_span > 0 && col_span > 0 && (row_span > 1 || col_span > 1) {
            let _ = table.merge_cells(row, column, row_span, col_span);
        }
    }

    let block = RichBlock::table_block(id, table);
    let table = block
        .typed_table()
        .ok_or_else(|| "invalid imported DOCX table block".to_string())?;
    let map = crate::tables::TableTextMap::new(table);
    let mut references = Vec::new();
    let mut revisions = Vec::new();
    let mut revision_ids = std::collections::HashSet::new();
    for (row, cells) in row_references.iter().enumerate() {
        for (column, cell_references) in cells.iter().enumerate() {
            let Some(range) = map.cell_range(row, column) else {
                continue;
            };
            references.extend(cell_references.iter().map(|reference| FootnoteReference {
                ooxml_id: reference.ooxml_id,
                block_id: id,
                offset: range.start + reference.offset,
            }));
        }
    }
    for (row, cells) in row_revisions.iter().enumerate() {
        for (column, cell_revisions) in cells.iter().enumerate() {
            let Some(range) = map.cell_range(row, column) else {
                continue;
            };
            for mut revision in cell_revisions.iter().cloned() {
                if !revision_ids.insert(revision.id) {
                    return Err(
                        "DOCX revision ID is reused within table cells or paragraphs".into(),
                    );
                }
                revision.anchor.block_id = id;
                revision.anchor.start += range.start;
                revision.anchor.end += range.start;
                revision.anchor.end_block_id = None;
                let prefix = block
                    .text
                    .as_str()
                    .get(..revision.anchor.start)
                    .ok_or_else(|| "DOCX table revision anchor is outside its table".to_string())?;
                revision.anchor.prefix_sha256 = crate::zip::sha256(prefix.as_bytes());
                revisions.push(revision);
            }
        }
    }
    Ok(Some((block, next_cursor, references, revisions)))
}

pub(super) fn append_paragraph_mark_revisions(
    root_tag: &str,
    paragraph_xml: &str,
    text: &str,
    revisions: &mut Vec<LocalRevision>,
) -> Result<(), String> {
    let wrapped = format!("{root_tag}<w:body>{paragraph_xml}</w:body></w:document>");
    let document = roxmltree::Document::parse(&wrapped)
        .map_err(|error| format!("invalid DOCX paragraph XML: {error}"))?;
    let paragraph = document
        .root_element()
        .descendants()
        .find(|node| node.has_tag_name((W_NS, "p")))
        .ok_or_else(|| "DOCX paragraph element is missing".to_string())?;
    let Some(ppr) = paragraph
        .children()
        .find(|node| node.has_tag_name((W_NS, "pPr")))
    else {
        return Ok(());
    };
    let Some(rpr) = ppr.children().find(|node| node.has_tag_name((W_NS, "rPr"))) else {
        return Ok(());
    };
    for node in rpr.children().filter(|node| node.is_element()) {
        let name = node.tag_name().name();
        let kind = match name {
            "ins" => RevisionKind::Insertion,
            "del" => RevisionKind::Deletion,
            "rPrChange" => {
                return Err("paragraph-mark formatting revisions are unsupported".into());
            }
            _ => continue,
        };
        let markup = revision_markup(node, kind)?;
        if let Some(existing) = revisions
            .iter_mut()
            .find(|revision| revision.id == markup.id)
        {
            if existing.kind != kind || existing.author != markup.author {
                return Err(
                    "DOCX paragraph-mark revision metadata conflicts with its text runs".into(),
                );
            }
            if existing.boundary_kind == RevisionBoundaryKind::ParagraphMark {
                return Err(
                    "multiple paragraph marks for one revision in a paragraph are unsupported"
                        .into(),
                );
            }
            let touches_mark = match kind {
                RevisionKind::Insertion => existing.end == text.len(),
                RevisionKind::Deletion => {
                    existing.start == text.len() && existing.end == text.len()
                }
                RevisionKind::Formatting => false,
            };
            if !touches_mark {
                return Err(
                    "DOCX paragraph-mark revision is not adjacent to its text fragment".into(),
                );
            }
            existing.boundary_kind = RevisionBoundaryKind::ParagraphMark;
            let marker = RevisionPayload {
                text: "\n".into(),
                runs: Vec::new(),
            };
            match kind {
                RevisionKind::Insertion => {
                    let payload = existing.after.as_mut().ok_or_else(|| {
                        "DOCX paragraph-mark insertion has no matching text payload".to_string()
                    })?;
                    append_payload(payload, marker);
                }
                RevisionKind::Deletion => {
                    let payload = existing.before.as_mut().ok_or_else(|| {
                        "DOCX paragraph-mark deletion has no matching text payload".to_string()
                    })?;
                    append_payload(payload, marker);
                }
                RevisionKind::Formatting => unreachable!(),
            }
        } else {
            let marker = RevisionPayload {
                text: "\n".into(),
                runs: Vec::new(),
            };
            revisions.push(LocalRevision {
                id: markup.id,
                author: markup.author,
                kind,
                boundary_kind: RevisionBoundaryKind::ParagraphMark,
                start: text.len(),
                end: text.len(),
                before: (kind == RevisionKind::Deletion).then(|| marker.clone()),
                after: (kind == RevisionKind::Insertion).then_some(marker),
            });
        }
    }
    Ok(())
}

pub(super) fn normalize_paragraph_mark_revisions(
    blocks: &mut Vec<RichBlock>,
    references: &[FootnoteReference],
    revisions: &mut [RevisionRecord],
    comments: &[super::super::comments_import::CommentAnchor],
    hyperlinks: &mut [crate::hyperlinks::HyperlinkSpan],
) -> Result<(), String> {
    let revision_blocks: Vec<(u64, u64)> = revisions
        .iter()
        .map(|revision| (revision.id, revision.anchor.block_id))
        .collect();
    for revision in revisions.iter_mut() {
        if revision.boundary_kind != RevisionBoundaryKind::ParagraphMark {
            continue;
        }
        let index = blocks
            .iter()
            .position(|block| block.id == revision.anchor.block_id)
            .ok_or_else(|| {
                "DOCX paragraph-mark revision refers to a missing paragraph".to_string()
            })?;
        if revision.kind == RevisionKind::Insertion && revision.anchor.end_block_id.is_none() {
            let next = blocks.get(index + 1).ok_or_else(|| {
                "DOCX paragraph-mark insertion has no following paragraph".to_string()
            })?;
            if blocks[index].text.is_empty()
                || next.text.is_empty()
                || blocks[index].typed_table().is_some()
                || next.typed_table().is_some()
                || blocks[index].is_image()
                || next.is_image()
                || blocks[index].kind == crate::CHART_BLOCK_KIND
                || next.kind == crate::CHART_BLOCK_KIND
            {
                return Err("DOCX paragraph-mark insertion spans unsupported blocks".into());
            }
            if revision.anchor.end != blocks[index].text.len_bytes() {
                return Err(
                    "DOCX paragraph-mark insertion is not at its paragraph boundary".into(),
                );
            }
            revision.anchor.end = 0;
            revision.anchor.end_block_id = Some(next.id);
            revision.anchor.prefix_sha256 =
                crate::zip::sha256(blocks[index].text.as_str().as_bytes());
            continue;
        }
        if revision.kind != RevisionKind::Deletion {
            continue;
        }
        let next = blocks
            .get(index + 1)
            .ok_or_else(|| "DOCX paragraph-mark deletion has no following paragraph".to_string())?;
        if blocks[index].kind != "paragraph"
            || next.kind != "paragraph"
            || blocks[index].text.is_empty()
            || next.text.is_empty()
            || blocks[index].typed_table().is_some()
            || next.typed_table().is_some()
            || blocks[index].image.is_some()
            || next.image.is_some()
            || blocks[index].chart.is_some()
            || next.chart.is_some()
            || blocks[index].style != next.style
        {
            return Err(
                "DOCX paragraph-mark deletion cannot merge these paragraph properties".into(),
            );
        }
        let merged_ids = [blocks[index].id, next.id];
        if references
            .iter()
            .any(|reference| merged_ids.contains(&reference.block_id))
            || comments
                .iter()
                .any(|comment| merged_ids.contains(&comment.block_id))
            || revision_blocks
                .iter()
                .any(|(id, block_id)| *id != revision.id && merged_ids.contains(block_id))
        {
            return Err(
                "DOCX paragraph-mark deletion overlaps comments, footnotes or other revisions"
                    .into(),
            );
        }
        if revision.anchor.start != blocks[index].text.len_bytes()
            || (revision.anchor.end != 0 && revision.anchor.end != revision.anchor.start)
            || (revision.anchor.end_block_id.is_some()
                && revision.anchor.end_block_id != Some(next.id))
        {
            return Err("DOCX paragraph-mark deletion fragments are not adjacent".into());
        }
        let first_len = blocks[index].text.len_bytes();
        let merged_id = blocks[index].id;
        let removed_id = next.id;
        // Spans collected against the pre-merge blocks move with the merge:
        // second-paragraph links keep their text on the merged block.
        for span in hyperlinks.iter_mut() {
            if span.block_id == removed_id {
                span.block_id = merged_id;
                span.start += first_len;
                span.end += first_len;
            }
        }
        let merged_text = format!("{}{}", blocks[index].text.as_str(), next.text.as_str());
        let mut merged = RichBlock::new(blocks[index].id, "paragraph", &merged_text);
        merged.style = blocks[index].style.clone();
        merged.runs = blocks[index].runs.clone();
        merged
            .runs
            .extend(next.runs.iter().map(|run| loom_text::StyleRun {
                start: run.start + first_len,
                end: run.end + first_len,
                style: run.style.clone(),
            }));
        revision.anchor.end = revision.anchor.start;
        revision.anchor.end_block_id = None;
        revision.anchor.prefix_sha256 =
            crate::zip::sha256(&merged.text.as_str().as_bytes()[..revision.anchor.start]);
        blocks[index] = merged;
        blocks.remove(index + 1);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VMerge {
    None,
    Restart,
    Continue,
}

fn live_grid_columns(tbl_xml: &str) -> usize {
    let mut reader = quick_xml::Reader::from_str(tbl_xml);
    let mut depth = 0usize;
    let mut in_live_grid = false;
    let mut count = 0usize;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(tag)) => {
                let name = tag.name();
                if depth == 1 && name.as_ref() == b"w:tblGrid" {
                    in_live_grid = true;
                } else if in_live_grid && depth == 2 && name.as_ref() == b"w:gridCol" {
                    count += 1;
                }
                depth += 1;
            }
            Ok(quick_xml::events::Event::Empty(tag)) => {
                if in_live_grid && depth == 2 && tag.name().as_ref() == b"w:gridCol" {
                    count += 1;
                }
            }
            Ok(quick_xml::events::Event::End(tag)) => {
                depth = depth.saturating_sub(1);
                if depth == 1 && tag.name().as_ref() == b"w:tblGrid" {
                    in_live_grid = false;
                }
            }
            Ok(quick_xml::events::Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    count
}

fn live_cell_layout(tc_xml: &str) -> (usize, VMerge) {
    let mut reader = quick_xml::Reader::from_str(tc_xml);
    let mut depth = 0usize;
    let mut in_live_tc_pr = false;
    let mut grid_span = 1usize;
    let mut v_merge = VMerge::None;
    let mut read_attr = |tag: &quick_xml::events::BytesStart<'_>| {
        if tag.name().as_ref() == b"w:gridSpan" {
            for attr in tag.attributes().with_checks(false).flatten() {
                if attr.key.as_ref() == b"w:val" {
                    if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                        if let Ok(parsed) = val.parse::<usize>() {
                            if parsed > 0 {
                                grid_span = parsed;
                            }
                        }
                    }
                }
            }
        } else if tag.name().as_ref() == b"w:vMerge" {
            let mut restart = false;
            for attr in tag.attributes().with_checks(false).flatten() {
                if attr.key.as_ref() == b"w:val" {
                    if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                        if val.eq_ignore_ascii_case("restart") {
                            restart = true;
                        }
                    }
                }
            }
            v_merge = if restart {
                VMerge::Restart
            } else {
                VMerge::Continue
            };
        }
    };
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(tag)) => {
                if depth == 1 && tag.name().as_ref() == b"w:tcPr" {
                    in_live_tc_pr = true;
                } else if in_live_tc_pr && depth == 2 {
                    read_attr(&tag);
                }
                depth += 1;
            }
            Ok(quick_xml::events::Event::Empty(tag)) => {
                if in_live_tc_pr && depth == 2 {
                    read_attr(&tag);
                }
            }
            Ok(quick_xml::events::Event::End(tag)) => {
                depth = depth.saturating_sub(1);
                if depth == 1 && tag.name().as_ref() == b"w:tcPr" {
                    in_live_tc_pr = false;
                }
            }
            Ok(quick_xml::events::Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (grid_span, v_merge)
}

fn live_row_has_tbl_header(tr_xml: &str) -> bool {
    let mut reader = quick_xml::Reader::from_str(tr_xml);
    let mut depth = 0usize;
    let mut in_live_tr_pr = false;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(tag)) => {
                if depth == 1 && tag.name().as_ref() == b"w:trPr" {
                    in_live_tr_pr = true;
                } else if in_live_tr_pr && depth == 2 && tag.name().as_ref() == b"w:tblHeader" {
                    return true;
                }
                depth += 1;
            }
            Ok(quick_xml::events::Event::Empty(tag)) => {
                if in_live_tr_pr && depth == 2 && tag.name().as_ref() == b"w:tblHeader" {
                    return true;
                }
            }
            Ok(quick_xml::events::Event::End(tag)) => {
                depth = depth.saturating_sub(1);
                if depth == 1 && tag.name().as_ref() == b"w:trPr" {
                    in_live_tr_pr = false;
                }
            }
            Ok(quick_xml::events::Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::parse_table;

    #[test]
    fn paragraph_format_revisions_in_table_cells_fail_closed() {
        let xml = r#"<w:tbl><w:tr><w:tc><w:p><w:pPr><w:jc w:val="right"/><w:pPrChange w:id="1" w:author="Reviewer"><w:pPr><w:jc w:val="center"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
        let root_tag = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#;
        let error = match parse_table(xml, 0, 1, root_tag) {
            Err(error) => error,
            Ok(_) => panic!("table-cell paragraph-format revisions must fail closed"),
        };
        assert!(error.contains("paragraph-format revisions in table cells are not supported"));
    }
}
