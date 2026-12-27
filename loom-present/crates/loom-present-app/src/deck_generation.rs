//! Which deck the window holds. Every install of a different live deck advances
//! the generation. Background work (a media file still being read, a narration
//! take still recording) captures the generation when it starts and is dropped
//! when the generation has moved on, even when the replacement reuses the same
//! deck and slide ids.

use loom_present_core::PresentationDocument;
use std::cell::Cell;

thread_local! {
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

/// The generation of the deck on screen.
pub(crate) fn current() -> u64 {
    GENERATION.with(Cell::get)
}

/// Records that the live deck was replaced by another one.
pub(crate) fn advance() {
    GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));
}

/// Whether work that captured `generation` still belongs to the deck on screen.
pub(crate) fn is_current(generation: u64) -> bool {
    current() == generation
}

/// Why a picked media file may not be added to `document` now, or `None` when it
/// may. `captured` is the generation when the read began and `live` the
/// generation now. `target` is the (deck id, slide id) the file was picked for.
/// A soundtrack is deck-wide, so only the deck must still match for it.
pub(crate) fn insertion_target_error(
    captured: u64,
    live: u64,
    target: &(String, String),
    document: &PresentationDocument,
    soundtrack: bool,
    name: &str,
) -> Option<String> {
    if captured != live {
        return Some(format!(
            "the deck was replaced while '{name}' was being read"
        ));
    }
    let slide = document.active_slide().map_or("", |s| s.id.as_str());
    if document.id != target.0 || (!soundtrack && slide != target.1) {
        return Some(format!("the slide changed while '{name}' was being read"));
    }
    None
}
