//! Recovery drafts remember the file they were edited from.
//!
//! A draft is the deck package wrapped with the path of its file, recorded as one
//! recovery entry. The path and the content therefore reach recovery together: a
//! relaunch can restore the draft under its own file name, and a draft of a
//! different file can be kept instead of replacing the file just opened. Drafts
//! written before this header existed are plain deck packages and read as
//! untitled work.
//!
//! Audio and video never go into the journal, which is rewritten on every edit.
//! Each clip is stored once, by content id, in `media/` beside it. Drafts that
//! still carry their clips inside the package open as before.

use std::path::{Path, PathBuf};

use loom_present_core::{
    load_presentation_session_with_media, save_presentation_session,
    save_presentation_session_without_media, PresentationSession,
};

const HEADER: &[u8] = b"loom-present draft 1\n";

/// A draft whose clips live beside it in `media/`. Earlier readers do not know this
/// header and reject the entry; they would otherwise recover the deck without
/// its audio, video and narration and then replace the journal entry.
const HEADER_WITH_MEDIA: &[u8] = b"loom-present draft 2\n";

/// A draft entry split back into the file it came from and its deck package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Draft {
    /// The file the draft was edited from; `None` for untitled work.
    pub(crate) source: Option<PathBuf>,
    /// The deck package, exactly as `save_presentation_session` wrote it.
    pub(crate) package: Vec<u8>,
}

/// Where the live recovery store keeps its clips.
fn media_directory() -> Result<PathBuf, String> {
    loom_production::snapshot::application_state_directory("org.loom.present")
        .map(|store| store.join("media"))
        .map_err(|error| error.to_string())
}

/// The recovery entry for `session`, edited from `source` (`None` when untitled).
pub(crate) fn payload(
    session: &PresentationSession,
    source: Option<&Path>,
) -> Result<Vec<u8>, String> {
    payload_in(&media_directory()?, session, source)
}

fn payload_in(
    media: &Path,
    session: &PresentationSession,
    source: Option<&Path>,
) -> Result<Vec<u8>, String> {
    // Clips are on disk before the entry that names them is recorded.
    for id in session.document.used_media() {
        let asset = session
            .document
            .media
            .get(id)
            .ok_or_else(|| format!("media '{id}' has no data and cannot be recovered"))?;
        let path = media.join(id);
        // The name is the content hash and the write is atomic.
        if std::fs::metadata(&path).is_ok_and(|m| m.len() == asset.bytes.len() as u64) {
            continue;
        }
        std::fs::create_dir_all(media).map_err(|e| format!("recovery media folder: {e}"))?;
        loom_storage::atomic_write(&path, &asset.bytes)
            .map_err(|e| format!("could not keep a media clip for recovery: {e}"))?;
    }
    let header = if session.document.used_media().is_empty() {
        HEADER
    } else {
        HEADER_WITH_MEDIA
    };
    Ok(wrap_under(
        header,
        source,
        &save_presentation_session_without_media(session)?,
    ))
}

/// Copies every clip in the store's `media` folder beside a kept unreadable draft,
/// in a folder named after the draft. The draft's journal bytes name those clips,
/// so the copy is what makes the draft repairable after the store is reset. A
/// clip already copied is not written again.
pub(crate) fn preserve_media_beside(
    preserved_draft: &Path,
    store_media: &Path,
) -> Result<(), String> {
    let entries = match std::fs::read_dir(store_media) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("could not read the recovery media: {error}")),
    };
    let mut folder = preserved_draft.as_os_str().to_os_string();
    folder.push(".media");
    let folder = PathBuf::from(folder);
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("could not create '{}': {error}", folder.display()))?;
    for entry in entries {
        let source = entry.map_err(|error| error.to_string())?.path();
        let Some(name) = source.file_name() else {
            continue;
        };
        if !source.is_file() {
            continue;
        }
        let bytes = std::fs::read(&source)
            .map_err(|error| format!("could not read '{}': {error}", source.display()))?;
        let target = folder.join(name);
        if std::fs::read(&target).is_ok_and(|kept| kept == bytes) {
            continue;
        }
        loom_storage::atomic_write(&target, &bytes)
            .map_err(|error| format!("could not keep '{}': {error}", target.display()))?;
    }
    Ok(())
}

/// Drops the clips of `store` that `session` no longer uses, after a save.
pub(crate) fn prune_media(store: &Path, session: &PresentationSession) {
    let keep = session.document.used_media();
    for entry in std::fs::read_dir(store.join("media")).into_iter().flatten() {
        let Ok(entry) = entry else { continue };
        if !entry.file_name().to_str().is_some_and(|n| keep.contains(n)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The header, the file path and the package, in that order: the draft 1 form,
/// which carries no clips. Tests build older entries with it.
#[cfg(test)]
pub(crate) fn wrap(source: Option<&Path>, package: &[u8]) -> Vec<u8> {
    wrap_under(HEADER, source, package)
}

fn wrap_under(header: &[u8], source: Option<&Path>, package: &[u8]) -> Vec<u8> {
    // A path that is not valid text cannot be written down, so such a draft reads
    // as untitled work rather than as a guess at its file.
    let source = source.and_then(Path::to_str).unwrap_or("");
    let mut bytes = Vec::with_capacity(header.len() + 24 + source.len() + package.len());
    bytes.extend_from_slice(header);
    bytes.extend_from_slice(format!("{}\n", source.len()).as_bytes());
    bytes.extend_from_slice(source.as_bytes());
    bytes.extend_from_slice(package);
    bytes
}

/// Splits a recovery entry. Anything without a header is an older plain package.
pub(crate) fn split_entry(bytes: &[u8]) -> Result<Draft, String> {
    let rest = bytes
        .strip_prefix(HEADER)
        .or_else(|| bytes.strip_prefix(HEADER_WITH_MEDIA));
    let Some(rest) = rest else {
        return Ok(Draft {
            source: None,
            package: bytes.to_vec(),
        });
    };
    let newline = rest
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or("the draft header is cut short")?;
    let length: usize = std::str::from_utf8(&rest[..newline])
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or("the draft header has no path length")?;
    let body = &rest[newline + 1..];
    if body.len() < length {
        return Err("the draft's file path is cut short".into());
    }
    let (path, package) = body.split_at(length);
    let path =
        std::str::from_utf8(path).map_err(|_| "the draft's file path is not text".to_string())?;
    Ok(Draft {
        source: (!path.is_empty()).then(|| PathBuf::from(path)),
        package: package.to_vec(),
    })
}

/// A recovery entry whose package also loads, with the deck it holds. The
/// returned package is complete, so it can be written out as a deck file.
pub(crate) fn read(bytes: &[u8]) -> Result<(Draft, PresentationSession), String> {
    read_in(&media_directory()?, bytes)
}

fn read_in(media: &Path, bytes: &[u8]) -> Result<(Draft, PresentationSession), String> {
    let mut draft = split_entry(bytes)?;
    let session = load_presentation_session_with_media(&draft.package, &|id| {
        std::fs::read(media.join(id)).ok()
    })?;
    if !session.document.used_media().is_empty() {
        draft.package = save_presentation_session(&session)?;
    }
    Ok((draft, session))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample_session;

    #[test]
    fn a_draft_keeps_its_file_path_and_its_package() {
        let session = sample_session();
        let path = Path::new("/decks/Quarterly plan.loomdeck");
        let bytes = payload(&session, Some(path)).expect("payload");
        let (draft, deck) = read(&bytes).expect("read");
        assert_eq!(draft.source.as_deref(), Some(path));
        assert_eq!(deck.document.slides.len(), session.document.slides.len());
    }

    #[test]
    fn an_untitled_draft_has_no_source_and_older_packages_read_as_untitled() {
        let session = sample_session();
        let (untitled, _) = read(&payload(&session, None).expect("payload")).expect("read");
        assert_eq!(untitled.source, None);

        let plain = save_presentation_session(&session).expect("package");
        let legacy = split_entry(&plain).expect("legacy");
        assert_eq!(legacy.source, None);
        assert_eq!(legacy.package, plain);
    }

    #[test]
    fn clips_stay_out_of_the_journal_and_come_back_after_a_crash() {
        use loom_production::snapshot::SnapshotRecovery;
        let dir = crate::movie_export::TempDir::new("recovery-media").unwrap();
        let media = dir.0.join("media");
        let mut session = sample_session();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 1 << 20]).unwrap();
        session.set_soundtrack(Some(clip.clone()));

        let entry = payload_in(&media, &session, None).unwrap();
        assert!(entry.len() < 1 << 19, "{} bytes", entry.len());
        SnapshotRecovery::open_at(&dir.0)
            .unwrap()
            .record("edit", entry)
            .unwrap();
        // No save and no shutdown: a fresh service reads what is on disk.
        let restored = SnapshotRecovery::open_at(&dir.0)
            .unwrap()
            .take_restored_payload()
            .unwrap();
        let (draft, deck) = read_in(&media, &restored).unwrap();
        assert_eq!(*deck.document.media[&clip.id].bytes, *clip.bytes);
        // A kept draft written from this package opens on its own.
        assert!(loom_present_core::load_presentation_session(&draft.package).is_ok());

        // Drafts from before this change carry their clips.
        let old = wrap(None, &save_presentation_session(&session).unwrap());
        assert!(read_in(&dir.0.join("none"), &old).is_ok());

        session.set_soundtrack(None);
        prune_media(&dir.0, &session);
        assert!(!media.join(&clip.id).exists());
    }

    #[test]
    fn a_draft_with_clips_uses_a_header_the_previous_reader_rejects() {
        let mut session = sample_session();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).unwrap();
        session.set_soundtrack(Some(clip));
        let dir = crate::movie_export::TempDir::new("recovery-header").unwrap();
        let entry = payload_in(&dir.0.join("media"), &session, None).unwrap();
        // The earlier reader strips only the first header and would read the rest
        // as a plain package, which fails instead of recovering without the clip.
        assert!(entry.strip_prefix(HEADER).is_none());
        assert!(entry.starts_with(HEADER_WITH_MEDIA));
        let (_, restored) = read_in(&dir.0.join("media"), &entry).unwrap();
        assert!(restored
            .document
            .media
            .contains_key(&session.document.soundtrack.clone().unwrap()));
    }

    #[test]
    fn a_draft_without_clips_keeps_the_header_older_readers_accept() {
        let session = sample_session();
        let dir = crate::movie_export::TempDir::new("recovery-plain").unwrap();
        let entry = payload_in(&dir.0.join("media"), &session, None).unwrap();
        assert!(entry.starts_with(HEADER));
    }

    #[test]
    fn kept_media_survives_the_store_being_cleared() {
        let dir = crate::movie_export::TempDir::new("kept-media").unwrap();
        let store_media = dir.0.join("store").join("media");
        std::fs::create_dir_all(&store_media).unwrap();
        std::fs::write(
            store_media.join("audio-0000000000000001.mp3"),
            b"clip-bytes",
        )
        .unwrap();
        let kept = dir.0.join("kept").join("Deck (unsaved 1).recovered");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, b"journal").unwrap();

        preserve_media_beside(&kept, &store_media).unwrap();
        // The reset that follows removes the store's clips.
        std::fs::remove_dir_all(&store_media).unwrap();

        let copied = dir
            .0
            .join("kept")
            .join("Deck (unsaved 1).recovered.media")
            .join("audio-0000000000000001.mp3");
        assert_eq!(std::fs::read(copied).unwrap(), b"clip-bytes");
    }

    #[test]
    fn a_cut_short_header_is_an_error_and_never_a_guessed_path() {
        let full = wrap(Some(Path::new("/decks/a.loomdeck")), b"PK");
        // Cut inside the length line, right after it, and inside the path.
        assert!(split_entry(&full[..HEADER.len() + 1]).is_err());
        assert!(split_entry(&full[..HEADER.len() + 3]).is_err());
        assert!(split_entry(&full[..HEADER.len() + 9]).is_err());
        // A whole path followed by an empty package is a valid entry.
        let empty = wrap(Some(Path::new("/decks/a.loomdeck")), b"");
        assert_eq!(
            split_entry(&empty).expect("header").package,
            Vec::<u8>::new()
        );
    }
}
