//! Background work and the deck it was started for. A replacement deck can reuse
//! the same deck and slide ids, so the id check alone is not enough.

use super::deck_generation::{advance, current, insertion_target_error, is_current};
use loom_present_core::PresentationDocument;

fn target_of(document: &PresentationDocument) -> (String, String) {
    let slide = document.active_slide().unwrap().id.clone();
    (document.id.clone(), slide)
}

#[test]
fn replacing_the_deck_drops_work_started_for_the_old_one() {
    let started = current();
    advance();
    assert!(!is_current(started));
}

#[test]
fn work_started_with_no_replacement_still_applies() {
    let started = current();
    assert!(is_current(started));
}

#[test]
fn an_insertion_into_a_replacement_with_the_same_ids_is_rejected() {
    let open = PresentationDocument::new("deck", "Open");
    let target = target_of(&open);
    // A separately opened copy: same deck id, same slide ids, different content.
    let copy = PresentationDocument::new("deck", "Copy");
    assert!(insertion_target_error(4, 5, &target, &copy, false, "clip.mp4").is_some());
    assert!(insertion_target_error(4, 5, &target, &copy, true, "song.mp3").is_some());
}

#[test]
fn an_insertion_for_the_same_deck_and_slide_still_applies() {
    let open = PresentationDocument::new("deck", "Open");
    let target = target_of(&open);
    assert_eq!(
        insertion_target_error(4, 4, &target, &open, false, "clip.mp4"),
        None
    );
}

#[test]
fn a_soundtrack_still_applies_after_the_slide_moved_but_not_the_deck() {
    let mut open = PresentationDocument::new("deck", "Open");
    let target = target_of(&open);
    open.add_slide("Next", "content");
    assert_eq!(
        insertion_target_error(4, 4, &target, &open, true, "song.mp3"),
        None
    );
    assert!(insertion_target_error(4, 4, &target, &open, false, "clip.mp4").is_some());
}
