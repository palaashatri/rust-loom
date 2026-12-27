use loom_present_core::{MediaAsset, Narration, PresentationDocument, PresentationSession};

fn clip(bytes: &[u8]) -> MediaAsset {
    MediaAsset::from_bytes("voice.wav", bytes.to_vec()).unwrap()
}

/// A two-slide deck where the second slide has a recorded voice-over.
fn deck_with_narration_on_second_slide() -> (PresentationDocument, String, String) {
    let mut doc = PresentationDocument::new("deck", "Deck");
    doc.add_slide("Second", "content");
    let first = doc.slides[0].id.clone();
    let second = doc.slides[1].id.clone();
    let media = clip(&[1, 2, 3, 4]);
    doc.narrations.insert(
        second.clone(),
        Narration {
            media: media.id.clone(),
            ms: 1200,
        },
    );
    doc.media.insert(media.id.clone(), media);
    (doc, first, second)
}

#[test]
fn document_remove_slide_drops_the_deleted_slides_narration() {
    let (mut doc, first, second) = deck_with_narration_on_second_slide();
    assert!(doc.remove_slide(1).is_some());
    assert!(!doc.narrations.contains_key(&second));
    assert!(doc.slides.iter().all(|slide| slide.id != second));
    assert!(doc.slides.iter().any(|slide| slide.id == first));
}

#[test]
fn session_remove_slide_drops_narration_and_undo_restores_it() {
    let (doc, _first, second) = deck_with_narration_on_second_slide();
    let mut session = PresentationSession::new(doc);
    assert!(session.remove_slide(1));
    assert!(
        !session.document.narrations.contains_key(&second),
        "a removed slide must not keep its voice-over"
    );
    assert!(session.undo());
    assert!(
        session.document.narrations.contains_key(&second),
        "undo must bring the voice-over back with its slide"
    );
}

#[test]
fn a_later_slide_reusing_the_id_does_not_inherit_the_narration() {
    let (doc, _first, second) = deck_with_narration_on_second_slide();
    let mut session = PresentationSession::new(doc);
    assert!(session.remove_slide(1));
    session.document.add_slide("Replacement", "content");
    let reused = session.document.slides.last().unwrap();
    assert_eq!(reused.id, second, "the test needs the id to be reused");
    assert!(!session.document.narrations.contains_key(&reused.id));
}
