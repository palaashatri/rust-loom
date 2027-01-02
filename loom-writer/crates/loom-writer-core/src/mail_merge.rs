//! Mail merge: one copy of the document per CSV record, with each `{{field}}`
//! replaced by that record's value. Replacement goes through find-and-replace,
//! so formatting, links and comment anchors follow the text.

use crate::{FindOptions, MergeTemplate, WriterDocument};

/// Most records one merge will produce.
pub const MAX_MERGE_RECORDS: usize = 1000;

/// The field names and record count of a data file: what the dialog offers
/// before any document is merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeData {
    /// Column names, in header order.
    pub fields: Vec<String>,
    /// Number of records below the header.
    pub records: usize,
}

/// Reads the data file's field names and record count.
pub fn describe_data(csv: &str) -> Result<MergeData, String> {
    let (fields, records) = parse_data(csv)?;
    Ok(MergeData {
        fields,
        records: records.len(),
    })
}

/// The header row and the records of a data file, checked against the rules
/// every merge needs: a header, at least one record, no repeated column name,
/// rows as wide as the header, and no more than `MAX_MERGE_RECORDS` records.
fn parse_data(csv: &str) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let mut rows = csv_rows(csv.strip_prefix('\u{feff}').unwrap_or(csv))?;
    rows.retain(|row| row.iter().any(|value| !value.is_empty()));
    if rows.len() < 2 {
        return Err("the data file needs a header row and at least one record".into());
    }
    if rows.len() - 1 > MAX_MERGE_RECORDS {
        return Err(format!(
            "the data file has more than {MAX_MERGE_RECORDS} records"
        ));
    }
    let header = rows.remove(0);
    if let Some(name) = first_duplicate(&header) {
        return Err(format!("the data file names the column {name} twice"));
    }
    if let Some((index, row)) = rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.len() != header.len())
    {
        return Err(format!(
            "record {} has {} fields but the header has {}",
            index + 1,
            row.len(),
            header.len()
        ));
    }
    Ok((header, rows))
}

/// The text of record `index` (counted from zero) of a merge, for the preview.
pub fn merged_record_text(doc: &WriterDocument, csv: &str, index: usize) -> Result<String, String> {
    let merged = merge_records(doc, csv)?;
    merged
        .get(index)
        .map(WriterDocument::editor_text)
        .ok_or_else(|| format!("there is no record {}", index + 1))
}

/// Merges `doc` with `csv`, whose first row names the fields. Refuses rather
/// than produce letters that are not what the data file says.
pub fn merge_records(doc: &WriterDocument, csv: &str) -> Result<Vec<WriterDocument>, String> {
    if !doc.tracked_changes.revisions().is_empty() {
        return Err("accept or reject the tracked changes before merging".into());
    }
    let (header, rows) = parse_data(csv)?;
    let used: Vec<String> = doc
        .blocks
        .iter()
        .flat_map(|block| MergeTemplate::new(block.text.as_str()).extract_fields())
        .collect();
    let columns: Vec<usize> = (0..header.len())
        .filter(|&column| used.contains(&header[column]))
        .collect();
    if let Some(missing) = used.iter().find(|field| !header.contains(field)) {
        return Err(format!("the data file has no column for {{{{{missing}}}}}"));
    }
    if columns.is_empty() {
        return Err(format!(
            "the document has no {{{{field}}}} that matches a column ({})",
            header.join(", ")
        ));
    }
    let options = FindOptions {
        case_sensitive: true,
        whole_word: false,
    };
    // Each column gets a marker built from two private-use characters that occur
    // nowhere in the template or the data, so no value can contain a marker and
    // be replaced again, and template text can never match one. The opening and
    // closing characters differ, so adjacent markers cannot match across their
    // boundary.
    let (open, close) = marker_delimiters(doc, &rows)?;
    let markers: Vec<String> = (0..header.len())
        .map(|column| format!("{open}{column}{close}"))
        .collect();
    Ok(rows
        .iter()
        .map(|row| {
            let mut merged = doc.clone();
            for &column in &columns {
                let field = format!("{{{{{}}}}}", header[column]);
                merged.replace_all_with(&field, &markers[column], options);
            }
            for &column in &columns {
                merged.replace_all_with(&markers[column], &row[column], options);
            }
            merged
        })
        .collect())
}

/// The first duplicated name in a CSV header, if any. One pass with a set, so a
/// wide header costs time linear in its length.
fn first_duplicate(header: &[String]) -> Option<&str> {
    let mut seen = std::collections::HashSet::with_capacity(header.len());
    header
        .iter()
        .find(|name| !seen.insert(name.as_str()))
        .map(String::as_str)
}

/// Two distinct private-use characters that appear in neither the template text
/// nor any record value: the opening and closing delimiters of every marker.
/// Refuses when fewer than two are free, rather than reusing one that a value
/// contains.
fn marker_delimiters(doc: &WriterDocument, rows: &[Vec<String>]) -> Result<(char, char), String> {
    let used = |character: char| {
        doc.blocks
            .iter()
            .any(|block| block.text.as_str().contains(character))
            || rows.iter().flatten().any(|value| value.contains(character))
    };
    let mut free = ('\u{e000}'..='\u{f8ff}').filter(|&character| !used(character));
    match (free.next(), free.next()) {
        (Some(open), Some(close)) => Ok((open, close)),
        _ => Err("the template and data use every marker character; shorten the data".into()),
    }
}

/// RFC 4180 rows: quoted fields may hold commas, quotes and line breaks.
fn csv_rows(csv: &str) -> Result<Vec<Vec<String>>, String> {
    let (mut rows, mut row, mut field, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = csv.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' if !quoted => {}
            _ => field.push(c),
        }
    }
    if quoted {
        return Err("the data file has a quote that is never closed".into());
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hyperlinks::HyperlinkSpan;
    use crate::RichBlock;
    use loom_objects::{Hyperlink, HyperlinkTarget};

    #[test]
    fn describe_data_names_the_fields_and_counts_the_records() {
        let data = describe_data("\u{feff}name,city\r\nAnn,Rome\r\n\r\nBo,Oslo\r\n").expect("data");
        assert_eq!(data.fields, ["name", "city"]);
        assert_eq!(data.records, 2);
    }

    #[test]
    fn describe_data_refuses_what_a_merge_would_refuse() {
        assert!(describe_data("name\n").is_err(), "no record");
        assert!(
            describe_data("name,name\nAnn,Bo\n").is_err(),
            "repeated column"
        );
        assert!(describe_data("name,city\nAnn\n").is_err(), "short record");
    }

    #[test]
    fn merged_record_text_picks_one_record_and_refuses_a_missing_one() {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", "Hi {{name}}")];
        let csv = "name\nAnn\nBo\n";
        assert_eq!(merged_record_text(&doc, csv, 1).expect("second"), "Hi Bo");
        assert!(merged_record_text(&doc, csv, 2).is_err());
    }

    #[test]
    fn each_record_gets_its_own_copy() {
        let mut doc = WriterDocument::new("letter", "Letter");
        let text = "Dear {{name}}, {{city}} see our site";
        doc.blocks = vec![RichBlock::new(1, "paragraph", text)];
        let start = text.find("our site").expect("link text");
        doc.hyperlinks.spans.push(HyperlinkSpan {
            block_id: 1,
            start,
            end: text.len(),
            link: Hyperlink {
                target: HyperlinkTarget::Url("https://example.com".into()),
                tooltip: None,
            },
        });
        let csv = "\u{feff}name,city\r\n\"Ann, Dr\",{{name}}\r\nBo,\"Rome\"\r\n\r\n";
        let merged = merge_records(&doc, csv).expect("merge");
        for copy in &merged {
            let span = &copy.hyperlinks.spans[0];
            assert_eq!(
                &copy.blocks[0].text.as_str()[span.start..span.end],
                "our site"
            );
        }
        let texts: Vec<_> = merged.iter().map(|d| d.blocks[0].text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Dear Ann, Dr, {{name}} see our site",
                "Dear Bo, Rome see our site"
            ]
        );
        for refused in ["unrelated\n1\n", "name\nAnn\n", "name,city\n\"Ann,x\n"] {
            assert!(merge_records(&doc, refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn first_duplicate_finds_the_first_repeated_name_in_a_wide_header() {
        let names: Vec<String> = (0..4096).map(|index| format!("column{index}")).collect();
        assert_eq!(first_duplicate(&names), None);
        let mut repeated = names.clone();
        repeated.push("column7".into());
        repeated.push("column9".into());
        assert_eq!(first_duplicate(&repeated), Some("column7"));
    }

    #[test]
    fn duplicate_header_names_are_refused() {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", "Hi {{name}}")];
        let error = merge_records(&doc, "name,name\nAnn,Bo\n").expect_err("duplicate header");
        assert!(error.contains("name"), "{error}");
        assert!(error.contains("twice"), "{error}");
    }

    #[test]
    fn records_must_match_the_header_field_count() {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", "Hi {{name}} of {{city}}")];
        for refused in ["name,city\nAnn,Rome,extra\n", "name,city\nAnn\n"] {
            let error = merge_records(&doc, refused).expect_err(refused);
            assert!(error.contains("record 1"), "{error}");
        }
        // An explicitly empty trailing field is a field.
        let merged = merge_records(&doc, "name,city\nAnn,\n").expect("empty field");
        assert_eq!(merged[0].blocks[0].text.as_str(), "Hi Ann of ");
    }

    #[test]
    fn values_cannot_collide_with_replacement_markers() {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", "{{name}}, {{city}}")];
        // The old marker text for column 1, as a value of column 0.
        let csv = "name,city\n\u{e000}1\u{e001},Rome\n";
        let merged = merge_records(&doc, csv).expect("merge");
        assert_eq!(merged[0].blocks[0].text.as_str(), "\u{e000}1\u{e001}, Rome");
    }

    #[test]
    fn adjacent_placeholders_merge_across_distinct_delimiters() {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", "{{city}}0{{name}}")];
        let merged = merge_records(&doc, "name,city\nAnn,Rome\n").expect("merge");
        assert_eq!(merged[0].blocks[0].text.as_str(), "Rome0Ann");
    }

    #[test]
    fn a_merge_that_has_no_free_marker_is_refused_not_corrupted() {
        // Every private-use character appears in the data, so none is free.
        let every_marker: String = ('\u{e000}'..='\u{f8ff}').collect();
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", "{{name}}, {{city}}")];
        let csv = format!("name,city\n{every_marker},Rome\n");
        let error = merge_records(&doc, &csv).expect_err("no free marker");
        assert!(error.contains("marker"), "{error}");
    }

    #[test]
    fn template_text_that_looks_like_markers_is_preserved() {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", "\u{e000}0\u{e001} {{name}}")];
        let merged = merge_records(&doc, "name\nAnn\n").expect("merge");
        assert_eq!(merged[0].blocks[0].text.as_str(), "\u{e000}0\u{e001} Ann");
    }
}
