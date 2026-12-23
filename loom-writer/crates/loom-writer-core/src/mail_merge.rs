//! Mail merge: one copy of the document per CSV record, with each `{{field}}`
//! replaced by that record's value. Replacement goes through find-and-replace,
//! so formatting, links and comment anchors follow the text.

use crate::{FindOptions, MergeTemplate, WriterDocument};

/// Most records one merge will produce.
pub const MAX_MERGE_RECORDS: usize = 1000;

/// Merges `doc` with `csv`, whose first row names the fields.
pub fn merge_records(doc: &WriterDocument, csv: &str) -> Result<Vec<WriterDocument>, String> {
    let mut rows = csv_rows(csv.strip_prefix('\u{feff}').unwrap_or(csv));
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
    let used: Vec<String> = doc
        .blocks
        .iter()
        .flat_map(|block| MergeTemplate::new(block.text.as_str()).extract_fields())
        .collect();
    let columns: Vec<usize> = (0..header.len())
        .filter(|&column| used.contains(&header[column]))
        .collect();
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
    Ok(rows
        .iter()
        .map(|row| {
            let mut merged = doc.clone();
            // Through private-use markers, so a value that itself looks like a
            // placeholder is not merged a second time.
            for &column in &columns {
                let field = format!("{{{{{}}}}}", header[column]);
                merged.replace_all_with(&field, &format!("\u{e000}{column}\u{e001}"), options);
            }
            for &column in &columns {
                let value = row.get(column).map_or("", String::as_str);
                merged.replace_all_with(&format!("\u{e000}{column}\u{e001}"), value, options);
            }
            merged
        })
        .collect())
}

/// RFC 4180 rows: quoted fields may hold commas, quotes and line breaks.
fn csv_rows(csv: &str) -> Vec<Vec<String>> {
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
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RichBlock;

    #[test]
    fn each_record_gets_its_own_copy() {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(
            1,
            "paragraph",
            "Dear {{name}}, {{city}} {{other}}",
        )];
        let csv = "\u{feff}name,city\r\n\"Ann, Dr\",{{name}}\r\nBo,\"Rome\"\r\n\r\n";
        let merged = merge_records(&doc, csv).expect("merge");
        let texts: Vec<_> = merged.iter().map(|d| d.blocks[0].text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Dear Ann, Dr, {{name}} {{other}}",
                "Dear Bo, Rome {{other}}"
            ]
        );
        assert!(merge_records(&doc, "unrelated\n1\n").is_err());
    }
}
