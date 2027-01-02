//! Resolves an OPC relationship `Target` to a package part path. Every DOCX
//! part importer (comments, footnotes, headers and footers, charts) uses this
//! one resolver, so the same target means the same part everywhere.

/// The package part path for `target`, relative to `word/` unless it starts
/// with `/`. `.` segments and empty segments are dropped, and `..` pops one
/// segment; a target that climbs above the package root is refused.
pub(in crate::docx) fn resolve_relationship_target(target: &str) -> Result<String, String> {
    if target.is_empty() || target.contains(['\\', '%', ':', '?', '#']) {
        return Err("DOCX relationship target is invalid".into());
    }
    let mut components: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        vec!["word"]
    };
    for component in target.trim_start_matches('/').split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if components.pop().is_none() {
                    return Err("DOCX relationship escapes the package".into());
                }
            }
            value => components.push(value),
        }
    }
    if components.is_empty() {
        return Err("DOCX relationship target is invalid".into());
    }
    Ok(components.join("/"))
}

#[cfg(test)]
mod tests {
    use super::resolve_relationship_target as resolve;

    #[test]
    fn relative_and_absolute_targets_resolve_to_one_path() {
        for target in ["comments.xml", "./comments.xml", "/word/comments.xml"] {
            assert_eq!(resolve(target).unwrap(), "word/comments.xml", "{target}");
        }
        assert_eq!(resolve("../word/x.xml").unwrap(), "word/x.xml");
        assert_eq!(
            resolve("/docProps/custom.xml").unwrap(),
            "docProps/custom.xml"
        );
    }

    #[test]
    fn targets_escaping_the_root_or_with_uri_syntax_are_refused() {
        assert!(resolve("../../x.xml")
            .unwrap_err()
            .contains("escapes the package"));
        for target in ["", "/", "a%20b.xml", "http://x/y.xml", "a?b", "a#b", "a\\b"] {
            assert!(resolve(target).is_err(), "{target:?}");
        }
    }
}
