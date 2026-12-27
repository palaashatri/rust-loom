//! Persistent left-status notices and document count projection.

use std::cell::RefCell;

std::thread_local! {
    static RECOVERY_NOTICE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Why the launch-requested file is not the document on screen
    /// (issue #135). Set once at startup; cleared when a document is
    /// opened or created in its place.
    static STARTUP_OPEN_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(crate) fn set_startup_open_error(error: Option<String>) {
    STARTUP_OPEN_ERROR.with(|cell| *cell.borrow_mut() = error);
}

pub(crate) fn get_startup_open_error() -> Option<String> {
    STARTUP_OPEN_ERROR.with(|cell| cell.borrow().clone())
}

pub(crate) fn set_recovery_notice(notice: Option<String>) {
    RECOVERY_NOTICE.with(|cell| *cell.borrow_mut() = notice);
}

pub(crate) fn get_recovery_notice() -> Option<String> {
    RECOVERY_NOTICE.with(|cell| cell.borrow().clone())
}

/// The notice for a startup that could not start crash recovery.
pub(crate) const RECOVERY_UNAVAILABLE: &str =
    "Recovery unavailable. Save regularly; crash recovery may be out of date.";

/// The projected status without the recovery-unavailable notice that leads it, or
/// `None` when the notice is not there. Other notices and the counts are kept.
pub(crate) fn without_recovery_unavailable(projected: &str) -> Option<String> {
    projected
        .strip_prefix(&format!("{RECOVERY_UNAVAILABLE} · "))
        .map(str::to_string)
}

/// A recovery write that succeeds has resumed recovery, so the unavailable notice no
/// longer holds and is dropped. Other notices, such as a restored draft, are kept.
/// Returns whether the notice was dropped.
pub(crate) fn clear_recovery_unavailable() -> bool {
    RECOVERY_NOTICE.with(|cell| {
        let mut notice = cell.borrow_mut();
        if notice.as_deref() == Some(RECOVERY_UNAVAILABLE) {
            *notice = None;
            true
        } else {
            false
        }
    })
}

#[cfg(test)]
mod recovery_notice_tests {
    use super::*;

    #[test]
    fn a_successful_recovery_write_clears_only_the_unavailable_notice() {
        set_recovery_notice(Some(RECOVERY_UNAVAILABLE.to_string()));
        assert!(clear_recovery_unavailable());
        assert_eq!(get_recovery_notice(), None);

        set_recovery_notice(Some("Restored your unsaved draft.".to_string()));
        assert!(!clear_recovery_unavailable());
        assert_eq!(
            get_recovery_notice().as_deref(),
            Some("Restored your unsaved draft.")
        );
        set_recovery_notice(None);
    }

    #[test]
    fn the_unavailable_notice_is_removed_from_the_projected_status() {
        let projected = format!("{RECOVERY_UNAVAILABLE} · 3 words · 15 chars");
        assert_eq!(
            without_recovery_unavailable(&projected).as_deref(),
            Some("3 words · 15 chars")
        );
        assert_eq!(without_recovery_unavailable("3 words · 15 chars"), None);
    }
}

/// The left status text: the document's counts, with paragraphs named as
/// writers name them (the model's block is an implementation term). Text that
/// has words also says how long it takes to read, so the estimate stays on
/// screen without a card that could cover the inspector's controls.
pub(crate) fn status_left_text(
    word_count: usize,
    char_count: usize,
    paragraph_count: usize,
) -> String {
    let counts = format!(
        "{} {} · {} {} · {} {}",
        word_count,
        if word_count == 1 { "word" } else { "words" },
        char_count,
        if char_count == 1 { "char" } else { "chars" },
        paragraph_count,
        if paragraph_count == 1 {
            "paragraph"
        } else {
            "paragraphs"
        }
    );
    match crate::reading_time::minutes_for_words(word_count) {
        minutes if minutes > 0 => format!("{counts} · ~{minutes} min read"),
        _ => counts,
    }
}

pub(crate) fn projected_status_left(
    word_count: usize,
    char_count: usize,
    paragraph_count: usize,
) -> String {
    let counts = status_left_text(word_count, char_count, paragraph_count);
    let mut notices: Vec<String> = Vec::new();
    if let Some(notice) = get_recovery_notice() {
        notices.push(notice);
    }
    if let Some(error) = get_startup_open_error() {
        notices.push(error);
    }
    if notices.is_empty() {
        counts
    } else {
        format!("{} · {counts}", notices.join(" · "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_status_left_prefixes_active_notices() {
        set_recovery_notice(None);
        set_startup_open_error(None);
        assert_eq!(
            projected_status_left(1, 5, 1),
            "1 word · 5 chars · 1 paragraph · ~1 min read"
        );
        set_startup_open_error(Some("Could not open foo.docx".to_string()));
        assert_eq!(
            projected_status_left(2, 10, 1),
            "Could not open foo.docx · 2 words · 10 chars · 1 paragraph · ~1 min read"
        );
        set_startup_open_error(None);
    }
}
