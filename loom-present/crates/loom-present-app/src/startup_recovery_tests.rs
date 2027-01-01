//! Startup with a recovered draft. The draft is restored as unsaved work, kept in
//! a file of its own, or the file opens clean when the two match. Nothing is
//! dropped silently. Each case was seen failing before the planner changed.

use std::path::{Path, PathBuf};

use loom_present_core::{
    export_pptx, inspect_pptx_unsupported, load_presentation_session, save_presentation_session,
    PresentationSession,
};

use crate::recovery_draft;
use crate::sample_session;
use crate::startup_recovery::{
    ensure_kept_draft_is_preserved, kept_drafts_directory, offer_readable_kept_drafts,
    startup_sessions, write_kept_draft, KeptDraft,
};

/// A fresh scratch folder for one test. The caller removes it.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "loom-present-startup-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir
}

/// The sample deck plus one slide: an edit that was never saved.
fn edited_sample() -> PresentationSession {
    let mut session = sample_session();
    session
        .document
        .add_slide("Added before the crash", "content");
    session
}

/// Writes `session` as a saved deck and returns its path.
fn save_to(dir: &Path, file: &str, session: &PresentationSession) -> PathBuf {
    let path = dir.join(file);
    let bytes = save_presentation_session(session).expect("package the deck");
    std::fs::write(&path, bytes).expect("write the saved deck");
    path
}

fn slide_count(session: &PresentationSession) -> usize {
    session.document.slides.len()
}

/// Writes an exported deck with a SmartArt part, which Present warns about and
/// skips during import.
fn save_unsupported_pptx(dir: &Path) -> PathBuf {
    let exported = export_pptx(&sample_session()).expect("export fixture PPTX");
    let archive = loom_package::zip::PackageArchive::from_bytes(&exported).expect("open PPTX");
    let mut unsupported = loom_package::zip::PackageArchive::new();
    for path in archive.paths() {
        if let Some(bytes) = archive.get(path) {
            unsupported
                .add(path, bytes.to_vec())
                .expect("copy PPTX part");
        }
    }
    unsupported
        .add("ppt/diagrams/data1.xml", b"<xml></xml>".to_vec())
        .expect("add unsupported SmartArt part");
    let bytes = unsupported.to_bytes().expect("package PPTX");
    assert!(
        inspect_pptx_unsupported(&bytes)
            .expect("inspect PPTX")
            .iter()
            .any(|warning| warning.contains("SmartArt")),
        "fixture must trigger the import warning"
    );
    let path = dir.join("unsupported.pptx");
    std::fs::write(&path, bytes).expect("write PPTX");
    if let Some(output) = std::env::var_os("LOOM_PRESENT_LOSSY_PPTX_OUT") {
        let output = PathBuf::from(output);
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).expect("create QA fixture directory");
        }
        std::fs::copy(&path, output).expect("copy verified lossy PPTX fixture");
    }
    path
}

#[test]
fn a_draft_of_the_opened_file_is_restored_as_unsaved_work() {
    let dir = scratch("same-path");
    let file = save_to(&dir, "deck.loomdeck", &sample_session());
    let bytes = recovery_draft::payload(&edited_sample(), Some(&file)).expect("draft");

    let plan = startup_sessions(Some(&bytes), Some(&file)).expect("startup");

    assert_eq!(
        slide_count(&plan.session),
        4,
        "the unsaved draft is what opens, not the file on disk"
    );
    assert_eq!(
        slide_count(&plan.baseline),
        3,
        "the file on disk is what Save and the close prompt compare with"
    );
    assert_eq!(plan.save_path.as_deref(), Some(file.as_path()));
    assert_eq!(plan.restored.as_deref(), Some("deck"));
    assert!(plan.kept.is_none(), "the same file keeps nothing aside");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_restored_draft_keeps_its_file_name_when_launched_without_a_path() {
    let dir = scratch("plain-launch");
    let file = save_to(&dir, "deck.loomdeck", &sample_session());
    let bytes = recovery_draft::payload(&edited_sample(), Some(&file)).expect("draft");

    let plan = startup_sessions(Some(&bytes), None).expect("startup");

    assert_eq!(
        plan.save_path.as_deref(),
        Some(file.as_path()),
        "Ctrl+S saves the draft over its own file"
    );
    assert_eq!(plan.restored.as_deref(), Some("deck"));
    assert_eq!(slide_count(&plan.session), 4);
    assert_eq!(slide_count(&plan.baseline), 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_draft_of_another_file_is_kept_while_the_requested_file_opens() {
    let dir = scratch("other-file");
    let requested = save_to(&dir, "requested.loomdeck", &sample_session());
    let other = dir.join("other.loomdeck");
    let bytes = recovery_draft::payload(&edited_sample(), Some(&other)).expect("draft");

    let plan = startup_sessions(Some(&bytes), Some(&requested)).expect("startup");

    assert_eq!(
        slide_count(&plan.session),
        3,
        "the requested file opens as saved"
    );
    assert_eq!(plan.save_path.as_deref(), Some(requested.as_path()));
    let kept = plan
        .kept
        .expect("the other file's draft is kept, not dropped");
    assert!(kept.readable);
    let reopened = load_presentation_session(&kept.bytes).expect("kept draft loads");
    assert_eq!(slide_count(&reopened), 4, "the kept bytes are the draft");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_lossy_startup_pptx_stays_pending_while_another_file_draft_is_current() {
    let dir = scratch("pptx-warning-keeps-recovery");
    let source = save_to(&dir, "recovered.loomdeck", &sample_session());
    let recovered = edited_sample();
    let recovery_bytes = recovery_draft::payload(&recovered, Some(&source)).expect("draft");
    let requested = save_unsupported_pptx(&dir);
    let requested_bytes = std::fs::read(&requested).expect("read PPTX fixture");

    let plan = startup_sessions(Some(&recovery_bytes), Some(&requested)).expect("startup");
    let expected_recovery_package =
        save_presentation_session(&recovered).expect("package recovered draft");

    assert!(
        crate::deck_guard::content_matches(&plan.session.document, &recovered.document),
        "the recovered deck must remain live until the lossy import is accepted"
    );
    assert_eq!(plan.session.transitions, recovered.transitions);
    assert_eq!(plan.save_path.as_deref(), Some(source.as_path()));
    assert_eq!(plan.restored.as_deref(), Some("recovered"));
    let pending = plan
        .pending_import
        .as_ref()
        .expect("lossy startup PowerPoint is held for a choice");
    assert_eq!(pending.path, requested);
    assert!(pending
        .warnings
        .iter()
        .any(|warning| warning.contains("SmartArt")));
    assert_eq!(slide_count(&pending.session), 3);
    assert_eq!(
        plan.kept.as_ref().map(|kept| kept.bytes.as_slice()),
        Some(expected_recovery_package.as_slice()),
        "the full recovered package must be available for quarantine on Continue"
    );
    assert_eq!(
        std::fs::read(&requested).expect("PPTX remains on disk"),
        requested_bytes,
        "planning an import must not mutate the requested PowerPoint file"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_same_source_pptx_draft_keeps_precedence_over_the_startup_file() {
    let dir = scratch("same-pptx-source");
    let requested = save_unsupported_pptx(&dir);
    let recovered = edited_sample();
    let recovery_bytes = recovery_draft::payload(&recovered, Some(&requested)).expect("draft");

    let plan = startup_sessions(Some(&recovery_bytes), Some(&requested)).expect("startup");

    assert!(crate::deck_guard::content_matches(
        &plan.session.document,
        &recovered.document
    ));
    assert_eq!(plan.session.transitions, recovered.transitions);
    assert!(plan.kept.is_none(), "same-source work stays in recovery");
    assert!(
        plan.pending_import.is_none(),
        "the same-source recovered draft remains the startup document"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unreadable_recovery_stays_untouched_while_a_lossy_startup_import_waits() {
    let dir = scratch("unreadable-pptx-warning");
    let requested = save_unsupported_pptx(&dir);
    let unreadable = b"not a readable recovery draft";

    let plan = startup_sessions(Some(unreadable), Some(&requested)).expect("startup");

    assert_eq!(
        slide_count(&plan.session),
        1,
        "the unrecovered deck state remains the blank current session"
    );
    assert_eq!(
        slide_count(&plan.baseline),
        1,
        "the blank session remains the saved baseline until Continue"
    );
    let pending = plan
        .pending_import
        .as_ref()
        .expect("the lossy PowerPoint still requires a choice");
    assert!(pending
        .warnings
        .iter()
        .any(|warning| warning.contains("SmartArt")));
    let kept = plan
        .kept
        .expect("unreadable recovery is deferred for preservation");
    assert!(!kept.readable);
    assert_eq!(kept.bytes.as_slice(), unreadable);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_untitled_draft_is_kept_beside_an_opened_file_and_restored_on_a_plain_launch() {
    let dir = scratch("untitled");
    let requested = save_to(&dir, "requested.loomdeck", &sample_session());
    // A draft recorded before drafts named their file.
    let legacy = save_presentation_session(&edited_sample()).expect("legacy package");

    let kept_plan = startup_sessions(Some(&legacy), Some(&requested)).expect("startup");
    assert!(
        kept_plan.kept.is_some(),
        "untitled work is kept when another file is opened"
    );
    assert_eq!(slide_count(&kept_plan.session), 3);

    let plain = startup_sessions(Some(&legacy), None).expect("startup");
    assert_eq!(slide_count(&plain.session), 4, "a plain launch restores it");
    assert_eq!(plain.save_path, None);
    assert!(plain.restored.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_draft_that_matches_its_file_opens_clean() {
    let dir = scratch("matches");
    let file = save_to(&dir, "deck.loomdeck", &sample_session());
    let bytes = recovery_draft::payload(&sample_session(), Some(&file)).expect("draft");

    let opened = startup_sessions(Some(&bytes), Some(&file)).expect("startup");
    assert_eq!(opened.restored, None, "nothing is unsaved");
    assert!(opened.kept.is_none());
    assert!(crate::deck_guard::content_matches(
        &opened.baseline.document,
        &opened.session.document
    ));

    let launched = startup_sessions(Some(&bytes), None).expect("startup");
    assert_eq!(launched.restored, None, "a plain launch is clean too");
    assert_eq!(launched.save_path.as_deref(), Some(file.as_path()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_draft_of_a_file_that_is_gone_is_restored_for_that_path() {
    let dir = scratch("missing");
    let file = dir.join("deleted.loomdeck");
    let bytes = recovery_draft::payload(&edited_sample(), Some(&file)).expect("draft");

    let plan = startup_sessions(Some(&bytes), Some(&file)).expect("startup");

    assert_eq!(slide_count(&plan.session), 4, "the draft is not lost");
    assert_eq!(plan.save_path.as_deref(), Some(file.as_path()));
    assert!(plan.restored.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unreadable_recovery_data_is_kept_as_it_was_found() {
    let plan = startup_sessions(Some(b"not a deck"), None).expect("startup");

    let kept = plan.kept.expect("unreadable data is kept, not dropped");
    assert!(!kept.readable);
    assert_eq!(kept.bytes, b"not a deck".to_vec());
    assert_eq!(slide_count(&plan.session), 1, "the window opens blank");
}

#[test]
fn kept_drafts_are_written_beside_the_recovery_store_and_never_overwritten() {
    let dir = scratch("written");
    let package = save_presentation_session(&edited_sample()).expect("package");
    let kept = KeptDraft {
        name: "deck".into(),
        bytes: package,
        readable: true,
    };

    let first = write_kept_draft(&dir, &kept, 7).expect("first write");
    let second = write_kept_draft(&dir, &kept, 7).expect("second write");

    assert_ne!(first, second, "a second draft never replaces the first");
    for path in [&first, &second] {
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("loomdeck"));
        let bytes = std::fs::read(path).expect("kept file");
        assert_eq!(
            slide_count(&load_presentation_session(&bytes).expect("loads")),
            4
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Installs a recovery service in a scratch folder for one test, and puts back the
/// service that was installed before, however the test ends.
struct ScratchRecovery {
    previous: Option<loom_production::snapshot::SnapshotRecovery>,
}

impl ScratchRecovery {
    fn install(directory: &Path) -> Self {
        let recovery = loom_production::snapshot::SnapshotRecovery::open_at(directory)
            .expect("open scratch recovery");
        let previous = crate::PRESENT_RECOVERY.with(|slot| slot.borrow_mut().replace(recovery));
        Self { previous }
    }
}

impl Drop for ScratchRecovery {
    fn drop(&mut self) {
        let previous = self.previous.take();
        crate::PRESENT_RECOVERY.with(|slot| *slot.borrow_mut() = previous);
    }
}

#[test]
fn unreadable_recovery_is_verified_byte_for_byte_before_a_choice_can_release_it() {
    // The default recovery location is damaged on purpose: this test must neither
    // read it nor depend on it.
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let damaged = loom_production::snapshot::application_state_directory("org.loom.present")
        .expect("default recovery location");
    std::fs::create_dir_all(damaged.parent().expect("state parent")).expect("state parent");
    std::fs::write(&damaged, b"damaged recovery store").expect("damaged store");

    let dir = scratch("verified-unreadable");
    let _recovery = ScratchRecovery::install(&dir.join("recovery"));
    let bytes = b"unreadable recovery bytes".to_vec();
    let kept = KeptDraft {
        name: "Unreadable recovered draft".into(),
        bytes: bytes.clone(),
        readable: false,
    };
    let mut preserved_path = None;

    let path = ensure_kept_draft_is_preserved(&dir, &kept, &mut preserved_path)
        .expect("quarantine exact recovery bytes");

    assert_eq!(
        path.extension().and_then(|extension| extension.to_str()),
        Some("recovered")
    );
    assert_eq!(preserved_path.as_deref(), Some(path.as_path()));
    assert_eq!(std::fs::read(&path).expect("quarantine bytes"), bytes);

    std::fs::write(&path, b"changed bytes").expect("tamper with quarantine fixture");
    assert!(
        ensure_kept_draft_is_preserved(&dir, &kept, &mut preserved_path).is_err(),
        "a changed quarantine must not be reported as preserved"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unreadable_draft_keeps_the_clips_the_previous_store_media_folder_holds() {
    // The journal names clips that the previous build kept in `<store>/media`.
    // Preservation must copy them beside the draft before the reset removes them.
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let store = loom_production::snapshot::application_state_directory("org.loom.present")
        .expect("recovery directory");
    let legacy = store.join("media");
    std::fs::create_dir_all(&legacy).expect("legacy media folder");
    std::fs::write(legacy.join("audio-0000000000000001.mp3"), b"clip-bytes").expect("clip");

    let dir = scratch("legacy-clips");
    let _recovery = ScratchRecovery::install(&dir.join("recovery"));
    let kept = KeptDraft {
        name: "Unreadable recovered draft".into(),
        bytes: b"journal naming audio-0000000000000001.mp3".to_vec(),
        readable: false,
    };
    let mut preserved_path = None;
    let path = ensure_kept_draft_is_preserved(&dir, &kept, &mut preserved_path)
        .expect("preserve the unreadable draft");

    let copied =
        PathBuf::from(format!("{}.media", path.display())).join("audio-0000000000000001.mp3");
    assert_eq!(
        std::fs::read(&copied).expect("clip kept beside the draft"),
        b"clip-bytes"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn kept_drafts_sit_beside_the_recovery_store_so_clearing_it_cannot_remove_them() {
    let _state_directory = crate::test_environment::lock_state_directory();
    let store = loom_production::snapshot::application_state_directory("org.loom.present")
        .expect("recovery directory");
    let kept = kept_drafts_directory().expect("kept drafts directory");

    assert!(
        !kept.starts_with(&store),
        "clearing the store removes its whole folder"
    );
    assert_eq!(kept.parent(), store.parent());
}

#[test]
fn an_unedited_draft_is_not_kept_as_unsaved_when_another_file_opens() {
    let dir = scratch("unedited-clean");
    let requested = save_to(&dir, "requested.loomdeck", &sample_session());
    let other = save_to(&dir, "other.loomdeck", &sample_session());
    // The other file was in recovery, but was UNEDITED (matches file on disk).
    let bytes = recovery_draft::payload(&sample_session(), Some(&other)).expect("draft");

    let plan = startup_sessions(Some(&bytes), Some(&requested)).expect("startup");
    assert!(
        plan.kept.is_none(),
        "an unedited draft is not kept as an unsaved file when opening another file"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_kept_draft_this_build_can_read_is_offered_as_a_deck_with_its_clips() {
    // An older build keeps the draft it cannot read, with the clips beside it.
    // A build that reads that format offers the draft as a deck file with clips.
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let dir = scratch("offer-readable");
    let mut session = edited_sample();
    let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).expect("clip");
    session.set_soundtrack(Some(clip.clone()));
    let bytes = recovery_draft::payload(&session, None).expect("draft with a clip");
    let kept = dir.join("Unreadable recovered draft (unsaved 1).recovered");
    std::fs::write(&kept, &bytes).expect("kept draft");
    recovery_draft::preserve_media_beside(
        &kept,
        &[recovery_draft::media_directory().expect("clip folder")],
        &bytes,
    )
    .expect("clips beside the kept draft");

    let offered = offer_readable_kept_drafts(&dir).expect("offer");

    let deck = dir.join("Unreadable recovered draft (unsaved 1).loomdeck");
    assert_eq!(offered, vec![deck.clone()]);
    let opened = load_presentation_session(&std::fs::read(&deck).expect("deck file"))
        .expect("the offered deck opens");
    assert_eq!(slide_count(&opened), 4);
    assert!(
        opened.document.media.contains_key(&clip.id),
        "the offered deck carries its clip"
    );
    assert!(
        offer_readable_kept_drafts(&dir)
            .expect("second offer")
            .is_empty(),
        "a deck already written is not written again"
    );
    assert!(kept.is_file(), "the kept draft is left as it was");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_kept_draft_this_build_cannot_read_is_not_offered() {
    let dir = scratch("offer-unreadable");
    let kept = dir.join("Unreadable recovered draft (unsaved 1).recovered");
    std::fs::write(&kept, b"damaged bytes").expect("kept draft");

    let offered = offer_readable_kept_drafts(&dir).expect("offer");

    assert!(offered.is_empty());
    assert_eq!(
        std::fs::read(&kept).expect("kept"),
        b"damaged bytes".to_vec()
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn clip_folders_of_removed_kept_drafts_are_removed_and_others_are_kept() {
    let dir = scratch("orphan-sidecars");
    let live = dir.join("Draft A (unsaved 1).recovered");
    std::fs::write(&live, b"draft").expect("kept draft");
    let live_sidecar = PathBuf::from(format!("{}.media", live.display()));
    let orphan_sidecar = dir.join("Draft B (unsaved 2).recovered.media");
    for folder in [&live_sidecar, &orphan_sidecar] {
        std::fs::create_dir_all(folder).expect("clip folder");
        std::fs::write(folder.join("audio-0000000000000001.mp3"), b"clip").expect("clip");
    }

    recovery_draft::remove_orphan_sidecars(&dir);

    assert!(live_sidecar.is_dir(), "a folder beside a kept draft stays");
    assert!(
        !orphan_sidecar.exists(),
        "a folder with no kept draft is removed"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_orphan_clip_folder_keeps_the_clips_a_surviving_kept_draft_names() {
    // Draft A survives without a copy of the clip; the copy beside draft B, which
    // is gone, is the only one left. Removing B's folder would strand draft A.
    let dir = scratch("orphan-shared-clip");
    let shared = "audio-0000000000000001.mp3";
    let surviving = dir.join("Draft A (unsaved 1).recovered");
    std::fs::write(&surviving, format!("journal naming {shared}")).expect("kept draft");
    let orphan_sidecar = dir.join("Draft B (unsaved 2).recovered.media");
    std::fs::create_dir_all(&orphan_sidecar).expect("clip folder");
    std::fs::write(orphan_sidecar.join(shared), b"clip").expect("shared clip");
    std::fs::write(
        orphan_sidecar.join("audio-0000000000000002.mp3"),
        b"unused clip",
    )
    .expect("unused clip");

    recovery_draft::remove_orphan_sidecars(&dir);

    assert_eq!(
        std::fs::read(orphan_sidecar.join(shared)).expect("shared clip kept"),
        b"clip".to_vec(),
        "a clip a surviving kept draft names was removed with its folder"
    );
    assert!(
        !orphan_sidecar.join("audio-0000000000000002.mp3").exists(),
        "an unused clip of the removed draft was kept"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_kept_draft_whose_clips_sit_beside_the_store_is_offered_without_a_sidecar() {
    // A build that predates clip sidecars keeps a draft in the media format and
    // leaves its clips in the clip folder beside the store. This build reads that
    // folder, so the draft is offered with its clip instead of staying unreadable.
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let dir = scratch("offer-without-sidecar");
    let mut session = edited_sample();
    let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).expect("clip");
    session.set_soundtrack(Some(clip.clone()));
    let bytes = recovery_draft::payload(&session, None).expect("draft with a clip");
    let kept = dir.join("Unreadable recovered draft (unsaved 1).recovered");
    std::fs::write(&kept, &bytes).expect("kept draft");

    let offered = offer_readable_kept_drafts(&dir).expect("offer");

    let deck = dir.join("Unreadable recovered draft (unsaved 1).loomdeck");
    assert_eq!(offered, vec![deck.clone()]);
    let opened = load_presentation_session(&std::fs::read(&deck).expect("deck file"))
        .expect("the offered deck opens");
    assert!(
        opened.document.media.contains_key(&clip.id),
        "the offered deck carries its clip"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_clip_folder_of_a_kept_draft_removed_by_hand_is_removed_at_the_next_startup() {
    // The user deleted a kept draft by hand. Nothing saves or resets before the next
    // start, so its clip folder must not wait for one: startup removes it.
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let dir = scratch("startup-orphan");
    let kept = dir.join("Draft A (unsaved 1).recovered");
    std::fs::write(&kept, b"draft bytes").expect("kept draft");
    let kept_sidecar = PathBuf::from(format!("{}.media", kept.display()));
    let gone_sidecar = dir.join("Draft B (unsaved 2).recovered.media");
    for folder in [&kept_sidecar, &gone_sidecar] {
        std::fs::create_dir_all(folder).expect("clip folder");
        std::fs::write(folder.join("audio-0000000000000001.mp3"), b"clip").expect("clip");
    }

    crate::startup_recovery::tidy_kept_drafts(&dir, None).expect("startup tidy");

    assert!(
        kept_sidecar.is_dir(),
        "a clip folder beside a kept draft stays"
    );
    assert!(
        !gone_sidecar.exists(),
        "a clip folder whose kept draft was removed stayed until a save or reset"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn startup_keeps_a_clip_the_live_journal_names_even_in_a_clip_folder_of_a_removed_draft() {
    // The only copy of the clip the live journal names sits in a folder whose kept
    // draft is gone. The journal is the current draft, so the clip must stay.
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let dir = scratch("startup-live-journal");
    let named = "audio-0000000000000001.mp3";
    let unnamed = "audio-0000000000000002.mp3";
    let orphan = dir.join("Draft B (unsaved 2).recovered.media");
    std::fs::create_dir_all(&orphan).expect("clip folder");
    std::fs::write(orphan.join(named), b"clip").expect("named clip");
    std::fs::write(orphan.join(unnamed), b"clip").expect("unnamed clip");
    let live = format!("journal naming {named}");

    crate::startup_recovery::tidy_kept_drafts(&dir, Some(live.as_bytes())).expect("startup tidy");

    assert_eq!(
        std::fs::read(orphan.join(named)).expect("named clip kept"),
        b"clip".to_vec(),
        "a clip the live journal names was removed at startup"
    );
    assert!(
        !orphan.join(unnamed).exists(),
        "an unused clip of the removed draft was kept at startup"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_draft_an_older_build_kept_and_cleared_is_offered_again_after_the_upgrade() {
    // Simulates the build before the draft 2 header (commit ebcfefc^): it reads only
    // the draft 1 header, cannot read a media draft, keeps the raw entry as an
    // unreadable `.recovered` file beside the store and clears the journal. The
    // clip folder beside the store is not part of that store, so it survives.
    use loom_production::snapshot::SnapshotRecovery;
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let store = loom_production::snapshot::application_state_directory("org.loom.present")
        .expect("recovery directory");
    let mut session = edited_sample();
    let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).expect("clip");
    session.set_soundtrack(Some(clip.clone()));
    let entry = recovery_draft::payload(&session, None).expect("draft 2 entry");
    SnapshotRecovery::open_at(&store)
        .expect("journal")
        .record("edit", entry.clone())
        .expect("record draft");

    // The older build's reader: only the draft 1 header is known.
    assert!(
        load_presentation_session(&entry).is_err(),
        "an older reader must not read a media draft"
    );
    let kept_dir = kept_drafts_directory().expect("kept drafts directory");
    std::fs::create_dir_all(&kept_dir).expect("kept folder");
    let kept = kept_dir.join("Unreadable recovered draft (unsaved 1).recovered");
    std::fs::write(&kept, &entry).expect("older build keeps the entry");
    SnapshotRecovery::open_at(&store)
        .expect("journal")
        .clear()
        .expect("older build clears the journal");

    // The upgrade: nothing is in the live journal, but the kept draft is offered.
    let journal = SnapshotRecovery::open_at(&store).expect("journal");
    assert!(
        journal.restored_payload().is_none(),
        "the journal still holds the draft"
    );
    let offered = offer_readable_kept_drafts(&kept_dir).expect("offer");
    let deck = kept_dir.join("Unreadable recovered draft (unsaved 1).loomdeck");
    assert_eq!(offered, vec![deck.clone()]);
    let opened = load_presentation_session(&std::fs::read(&deck).expect("deck")).expect("opens");
    assert!(
        opened.document.media.contains_key(&clip.id),
        "the offered draft lost its clip"
    );
    let _ = std::fs::remove_dir_all(&kept_dir);
}

#[test]
fn the_offered_draft_notice_is_not_dropped_behind_another_recovery_notice() {
    use crate::startup_recovery::startup_notice;
    let decks = vec![
        PathBuf::from("/kept/a.loomdeck"),
        PathBuf::from("/kept/b.loomdeck"),
    ];
    let both = startup_notice(Some("Restored unsaved changes to Talk".into()), Ok(decks))
        .expect("a notice");
    assert!(
        both.starts_with("Restored unsaved changes to Talk. "),
        "{both}"
    );
    assert!(both.contains("a.loomdeck (and 1 more beside it)"), "{both}");
    assert_eq!(startup_notice(None, Ok(Vec::new())), None);
    assert_eq!(
        startup_notice(Some("Kept".into()), Ok(Vec::new())).as_deref(),
        Some("Kept")
    );
}
