//! The dirty check's content comparison, without a window. Audio-only edits (the
//! soundtrack and the recorded narrations) are edits. The media map holds clips
//! the deck may no longer use, so changing it alone is not.

use super::deck_guard::content_matches;
use loom_present_core::{MediaAsset, Narration, PresentationDocument};

fn deck() -> PresentationDocument {
    PresentationDocument::new("deck", "Deck")
}

#[test]
fn a_soundtrack_change_alone_counts_as_an_edit() {
    let saved = deck();
    let mut edited = deck();
    edited.soundtrack = Some("audio-0000000000000001.wav".into());
    assert!(!content_matches(&saved, &edited));
    assert!(!content_matches(&edited, &saved));
}

#[test]
fn a_narration_change_alone_counts_as_an_edit() {
    let saved = deck();
    let mut edited = deck();
    let slide = saved.slides[0].id.clone();
    edited.narrations.insert(
        slide,
        Narration {
            media: "audio-0000000000000002.wav".into(),
            ms: 900,
        },
    );
    assert!(!content_matches(&saved, &edited));
}

#[test]
fn an_unused_media_entry_alone_is_not_an_edit() {
    let saved = deck();
    let mut edited = deck();
    let clip = MediaAsset::from_bytes("clip.wav", vec![1, 2, 3]).unwrap();
    edited.media.insert(clip.id.clone(), clip);
    assert!(content_matches(&saved, &edited));
}
