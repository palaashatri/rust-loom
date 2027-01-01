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
//! Each clip is stored once, by content id, in a folder beside the recovery store
//! (not inside it: clearing the store removes everything inside it, and an older
//! build that reads a draft 2 entry clears the store). Drafts that still carry
//! their clips inside the package open as before.

use std::path::{Path, PathBuf};

use loom_present_core::{
    load_presentation_session_with_media, save_presentation_session,
    save_presentation_session_without_media, MediaAsset, PresentationSession,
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

/// The live recovery store, for the application.
fn live_store() -> Result<PathBuf, String> {
    loom_production::snapshot::application_state_directory("org.loom.present")
        .map_err(|error| error.to_string())
}

/// Where the live recovery store keeps its clips: beside the store.
pub(crate) fn media_directory() -> Result<PathBuf, String> {
    live_store().map(|store| media_directory_beside(&store))
}

/// Every folder the live store's clips may be in, the current one first. Builds
/// before this one kept clips in a `media` folder inside the store, which a store
/// reset removes; a draft they wrote still names those clips.
pub(crate) fn media_sources() -> Result<Vec<PathBuf>, String> {
    live_store().map(|store| media_sources_beside(&store))
}

fn media_sources_beside(store: &Path) -> Vec<PathBuf> {
    vec![media_directory_beside(store), store.join("media")]
}

/// The clip folder for the recovery store at `store`. It sits beside the store,
/// because clearing the store removes every folder inside it.
fn media_directory_beside(store: &Path) -> PathBuf {
    let name = store.file_name().map_or_else(
        || "recovery".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    store
        .parent()
        .unwrap_or(store)
        .join(format!("{name}-media"))
}

/// The recovery entry for `session`, edited from `source` (`None` when untitled).
pub(crate) fn payload(
    session: &PresentationSession,
    source: Option<&Path>,
) -> Result<Vec<u8>, String> {
    payload_in(&media_directory()?, session, source)
}

#[cfg(test)]
thread_local! {
    /// How many clip copies a save has read, for the tests of that read.
    static CLIP_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Clip copies this process has read back and found equal to the clip, or has
/// written itself. A save then needs only the length check for them, on any
/// thread, so the automatic checkpoints on worker threads reuse the same set. The
/// content hash in the name means a copy can only ever be the one clip.
static VERIFIED_COPIES: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn verified_copies() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<PathBuf>> {
    VERIFIED_COPIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether the copy at `path` is the clip. A copy verified earlier on this thread
/// is trusted while its length is unchanged, so a save does not reread every
/// clip. A copy that is not the clip is never trusted again.
fn clip_copy_is_current(path: &Path, bytes: &[u8]) -> bool {
    let verified = verified_copies().contains(path);
    if verified && std::fs::metadata(path).is_ok_and(|m| m.len() == bytes.len() as u64) {
        return true;
    }
    let current = read_clip_copy(path).is_ok_and(|kept| kept == bytes);
    let mut verified = verified_copies();
    if current {
        verified.insert(path.to_path_buf());
    } else {
        verified.remove(path);
    }
    current
}

/// Reads a clip copy in the recovery store, to check it against the clip.
fn read_clip_copy(path: &Path) -> std::io::Result<Vec<u8>> {
    #[cfg(test)]
    CLIP_READS.with(|reads| reads.set(reads.get() + 1));
    std::fs::read(path)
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
        // The name is the content hash and the write is atomic. A copy that is not
        // the clip, even one of the same length, gives way to the clip.
        if clip_copy_is_current(&path, &asset.bytes) {
            continue;
        }
        std::fs::create_dir_all(media).map_err(|e| format!("recovery media folder: {e}"))?;
        loom_storage::atomic_write(&path, &asset.bytes)
            .map_err(|e| format!("could not keep a media clip for recovery: {e}"))?;
        verified_copies().insert(path.clone());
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

/// Copies the clips that `sources` hold and that `entry` names, beside a kept
/// unreadable draft, in a folder named after the draft. Only the named clips are
/// needed to repair the draft, so the others are left where they are. A clip
/// already copied is not written again. Call this before the reset removes any
/// of the sources.
pub(crate) fn preserve_media_beside(
    preserved_draft: &Path,
    sources: &[PathBuf],
    entry: &[u8],
) -> Result<(), String> {
    let mut folder = preserved_draft.as_os_str().to_os_string();
    folder.push(".media");
    let folder = PathBuf::from(folder);
    for source_dir in sources {
        let entries = match std::fs::read_dir(source_dir) {
            Ok(entries) => entries,
            // A source that is absent, or not a folder, holds no clips. Any other
            // failure stops the reset, so clips that could not be read are not lost.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                continue
            }
            Err(error) => return Err(format!("could not read the recovery media: {error}")),
        };
        std::fs::create_dir_all(&folder)
            .map_err(|error| format!("could not create '{}': {error}", folder.display()))?;
        for item in entries {
            let source = item.map_err(|error| error.to_string())?.path();
            let Some(name) = source.file_name() else {
                continue;
            };
            if !contains_bytes(entry, name.to_string_lossy().as_bytes()) {
                continue;
            }
            // A clip whose metadata cannot be read may still be a clip, so the
            // reset must not go ahead without it.
            let metadata = std::fs::metadata(&source)
                .map_err(|error| format!("could not inspect '{}': {error}", source.display()))?;
            if !metadata.is_file() {
                continue;
            }
            let bytes = std::fs::read(&source)
                .map_err(|error| format!("could not read '{}': {error}", source.display()))?;
            let target = folder.join(name);
            // A copy that is not the clip gives way to one that is, but never the reverse.
            let id = name.to_string_lossy();
            let write = match std::fs::read(&target) {
                Err(_) => true,
                Ok(kept) if kept == bytes => false,
                Ok(kept) => clip_matches(&id, &bytes) && !clip_matches(&id, &kept),
            };
            if !write {
                continue;
            }
            loom_storage::atomic_write(&target, &bytes)
                .map_err(|error| format!("could not keep '{}': {error}", target.display()))?;
        }
    }
    Ok(())
}

/// Drops the clips in `media` that `session` no longer uses, after a save. A clip
/// that a kept draft in `kept_drafts` still names stays: that draft can be repaired
/// only from it. Nothing is deleted unless every kept draft could be read, because
/// a draft that cannot be read may name any clip.
pub(crate) fn prune_media(media: &Path, session: &PresentationSession, kept_drafts: &Path) {
    remove_orphan_sidecars(kept_drafts);
    let used = session.document.used_media();
    let Ok(entries) = std::fs::read_dir(media) else {
        return;
    };
    let mut unused = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            return;
        };
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !used.contains(id.as_str()) {
            unused.push((id, entry.path()));
        }
    }
    if unused.is_empty() {
        return;
    }
    let ids: Vec<&str> = unused.iter().map(|(id, _)| id.as_str()).collect();
    let Ok(named) = named_by_kept_drafts(kept_drafts, &ids, &[]) else {
        return;
    };
    for (id, path) in &unused {
        if !named.contains(id.as_str()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Removes each `<draft>.media` folder in `kept_drafts` whose kept draft is gone.
/// A folder is kept only beside the draft it was written for, so once that draft
/// has been removed nothing can name its clips. Failures are ignored: the folder
/// is only retried on a later prune.
pub(crate) fn remove_orphan_sidecars(kept_drafts: &Path) {
    remove_orphan_sidecars_keeping(kept_drafts, &[]);
}

/// `remove_orphan_sidecars`, also keeping the clips that the live journal entry
/// `live` names. At startup the journal is the current draft and may not have been
/// copied into the clip folder yet, so a copy beside a removed draft can be its only
/// copy.
pub(crate) fn remove_orphan_sidecars_keeping(kept_drafts: &Path, live: &[u8]) {
    let Ok(entries) = std::fs::read_dir(kept_drafts) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(draft) = path
            .to_str()
            .and_then(|text| text.strip_suffix(".media"))
            .map(PathBuf::from)
        else {
            continue;
        };
        // Only a confirmed absence counts: an error leaves the clips in place.
        if path.is_dir() && matches!(draft.try_exists(), Ok(false)) {
            remove_unnamed_clips(&path, kept_drafts, live);
        }
    }
}

/// Removes the clips in an orphaned `folder` that no kept draft still names, then the
/// folder once it is empty. A clip a surviving draft names stays, even when it is
/// the only copy that draft has. Any listing failure or a name that is not text
/// keeps everything, because the folder's clips cannot then be matched to drafts.
fn remove_unnamed_clips(folder: &Path, kept_drafts: &Path, live: &[u8]) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut items = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            return;
        };
        items.push(entry.path());
    }
    let mut ids = Vec::new();
    for item in &items {
        let Some(name) = item.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        ids.push(name);
    }
    let Ok(named) = named_by_kept_drafts(kept_drafts, &ids, live) else {
        return;
    };
    for item in &items {
        let name = item.file_name().and_then(|name| name.to_str());
        if !name.is_some_and(|name| named.contains(name)) {
            // A folder inside the clip folder is not a clip and is left in place.
            let _ = std::fs::remove_file(item);
        }
    }
    // Removes the folder only when nothing in it is left.
    let _ = std::fs::remove_dir(folder);
}

/// Reads a kept draft from its bytes. Its clips were copied into `sidecar`, the
/// `<draft>.media` folder beside it, when this build kept the draft. A draft kept
/// by a build without sidecars still names clips in the clip folders of the store,
/// which stay on disk after a rollback, so those are searched too.
pub(crate) fn read_kept(
    bytes: &[u8],
    sidecar: &Path,
) -> Result<(Draft, PresentationSession), String> {
    let mut sources = vec![sidecar.to_path_buf()];
    sources.extend(media_sources()?);
    read_from(&sources, bytes)
}

/// The ids among `ids` that occur in the raw bytes of a kept draft, or in `live`.
/// A missing folder holds no kept drafts. Every kept file is read, one at a time, and
/// its bytes are released before the next is read; any listing or read failure is an
/// error.
fn named_by_kept_drafts(
    kept_drafts: &Path,
    ids: &[&str],
    live: &[u8],
) -> Result<std::collections::HashSet<String>, std::io::Error> {
    let mut found = std::collections::HashSet::new();
    for id in ids {
        if !id.is_empty() && contains_bytes(live, id.as_bytes()) {
            found.insert((*id).to_string());
        }
    }
    let entries = match std::fs::read_dir(kept_drafts) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if !std::fs::metadata(&path)?.is_file() {
            continue;
        }
        let bytes = std::fs::read(&path)?;
        for id in ids {
            if !id.is_empty() && !found.contains(*id) && contains_bytes(&bytes, id.as_bytes()) {
                found.insert((*id).to_string());
            }
        }
    }
    Ok(found)
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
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

/// Whether `bytes` are the clip named `id`. A clip id is derived from its bytes.
fn clip_matches(id: &str, bytes: &[u8]) -> bool {
    MediaAsset::id_for(id, bytes).is_ok_and(|computed| computed == id)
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
    read_from(&media_sources()?, bytes)
}

/// `read`, with the clips looked up in `sources` in order. A copy whose bytes are
/// the clip wins over a readable copy that is not, wherever it is.
fn read_from(sources: &[PathBuf], bytes: &[u8]) -> Result<(Draft, PresentationSession), String> {
    let mut draft = split_entry(bytes)?;
    let session = load_presentation_session_with_media(&draft.package, &|id| {
        let mut first = None;
        for dir in sources {
            if let Ok(copy) = std::fs::read(dir.join(id)) {
                if clip_matches(id, &copy) {
                    return Some(copy);
                }
                first.get_or_insert(copy);
            }
        }
        first
    })?;
    if !session.document.used_media().is_empty() {
        draft.package = save_presentation_session(&session)?;
    }
    Ok((draft, session))
}

#[cfg(test)]
fn read_in(media: &Path, bytes: &[u8]) -> Result<(Draft, PresentationSession), String> {
    read_from(&[media.to_path_buf()], bytes)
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
        prune_media(&media, &session, &dir.0.join("no-kept-drafts"));
        assert!(!media.join(&clip.id).exists());
    }

    #[test]
    fn a_draft_whose_clips_are_in_the_previous_builds_store_media_folder_still_reads() {
        // The previous build wrote clips to `<store>/media`, which the store reset
        // removes. Such a draft must read from there until it is preserved.
        let _state_directory = crate::test_environment::StateDirectoryScratch::new();
        let store = loom_production::snapshot::application_state_directory("org.loom.present")
            .expect("recovery directory");
        let legacy = store.join("media");
        let mut session = sample_session();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).unwrap();
        session.set_soundtrack(Some(clip.clone()));
        let entry = payload_in(&legacy, &session, None).unwrap();

        let (_, restored) = read(&entry).expect("a draft whose clips sit in the old folder reads");
        assert!(restored.document.media.contains_key(&clip.id));
    }

    #[test]
    fn preserving_copies_only_the_clips_the_unreadable_entry_names() {
        let dir = crate::movie_export::TempDir::new("preserve-named").unwrap();
        let sibling = dir.0.join("sibling");
        std::fs::create_dir_all(&sibling).unwrap();
        let named = "audio-0000000000000001.mp3";
        let unrelated = "audio-0000000000000002.mp3";
        std::fs::write(sibling.join(named), b"named").unwrap();
        std::fs::write(sibling.join(unrelated), b"unrelated").unwrap();
        let kept = dir.0.join("kept").join("Deck.recovered");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        let entry = format!("journal naming {named}").into_bytes();

        preserve_media_beside(&kept, std::slice::from_ref(&sibling), &entry).unwrap();
        let folder = PathBuf::from(format!("{}.media", kept.display()));
        assert_eq!(std::fs::read(folder.join(named)).unwrap(), b"named");
        assert!(
            !folder.join(unrelated).exists(),
            "a clip the unreadable entry does not name was kept beside it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_clip_whose_metadata_cannot_be_read_stops_preservation() {
        let dir = crate::movie_export::TempDir::new("preserve-metadata").unwrap();
        let legacy = dir.0.join("legacy");
        std::fs::create_dir_all(&legacy).unwrap();
        let id = "audio-0000000000000003.mp3";
        // A link whose target is missing: its metadata cannot be read.
        std::os::unix::fs::symlink(dir.0.join("gone"), legacy.join(id)).unwrap();
        let kept = dir.0.join("kept.recovered");
        let entry = format!("journal naming {id}").into_bytes();

        assert!(
            preserve_media_beside(&kept, std::slice::from_ref(&legacy), &entry).is_err(),
            "a clip that could not be inspected was passed over silently"
        );
    }

    #[test]
    fn an_invalid_sibling_copy_does_not_hide_an_intact_legacy_copy() {
        let _state_directory = crate::test_environment::StateDirectoryScratch::new();
        let store = loom_production::snapshot::application_state_directory("org.loom.present")
            .expect("recovery directory");
        let legacy = store.join("media");
        let sibling = media_directory_beside(&store);
        let mut session = sample_session();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).unwrap();
        session.set_soundtrack(Some(clip.clone()));
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(legacy.join(&clip.id), &*clip.bytes).unwrap();
        // A readable copy under the same id whose bytes are not the clip.
        std::fs::write(sibling.join(&clip.id), b"damaged").unwrap();
        let entry = payload_in(&legacy, &session, None).unwrap();

        let (_, restored) = read(&entry).expect("the intact legacy copy restores the draft");
        assert_eq!(*restored.document.media[&clip.id].bytes, *clip.bytes);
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
        std::fs::write(&kept, b"journal naming audio-0000000000000001.mp3").unwrap();

        preserve_media_beside(
            &kept,
            std::slice::from_ref(&store_media),
            b"journal naming audio-0000000000000001.mp3",
        )
        .unwrap();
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
    fn an_older_builds_store_reset_cannot_remove_the_clips_of_a_draft_it_keeps() {
        use loom_production::snapshot::SnapshotRecovery;
        let dir = crate::movie_export::TempDir::new("recovery-reset").unwrap();
        let store = dir.0.join("loom").join("org.loom.present");
        std::fs::create_dir_all(&store).unwrap();
        let mut session = sample_session();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).unwrap();
        session.set_soundtrack(Some(clip.clone()));
        let media = media_directory_beside(&store);
        let entry = payload_in(&media, &session, None).unwrap();
        SnapshotRecovery::open_at(&store)
            .unwrap()
            .record("edit", entry.clone())
            .unwrap();
        // An older build keeps the entry it cannot read, then clears the store.
        SnapshotRecovery::open_at(&store).unwrap().clear().unwrap();
        assert!(
            media.join(&clip.id).is_file(),
            "clearing the store removed the clip the kept draft names"
        );
        let (_, restored) = read_in(&media, &entry).unwrap();
        assert!(restored.document.media.contains_key(&clip.id));
    }

    #[test]
    fn a_pruning_pass_deletes_nothing_when_a_kept_draft_cannot_be_read() {
        let dir = crate::movie_export::TempDir::new("recovery-prune-unreadable").unwrap();
        let media = dir.0.join("media");
        let kept_drafts = dir.0.join("kept");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::create_dir_all(&kept_drafts).unwrap();
        let named = "audio-0000000000000001.mp3";
        let unnamed = "audio-0000000000000002.mp3";
        std::fs::write(media.join(named), b"clip").unwrap();
        std::fs::write(media.join(unnamed), b"clip").unwrap();
        std::fs::write(
            kept_drafts.join("readable.recovered"),
            format!("journal naming {named}"),
        )
        .unwrap();
        // A kept entry that cannot be read: its target does not exist.
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.0.join("gone"), kept_drafts.join("broken.recovered"))
            .unwrap();

        #[cfg(unix)]
        {
            prune_media(&media, &sample_session(), &kept_drafts);
            assert!(
                media.join(unnamed).is_file(),
                "a clip was deleted although a kept draft could not be read"
            );
            assert!(media.join(named).is_file());
        }

        // A kept folder that cannot be listed leaves the same clips in place.
        let not_a_folder = dir.0.join("not-a-folder");
        std::fs::write(&not_a_folder, b"file").unwrap();
        prune_media(&media, &sample_session(), &not_a_folder);
        assert!(
            media.join(unnamed).is_file(),
            "a clip was deleted with the kept folder unlistable"
        );

        // A missing kept folder holds no kept drafts, so unused clips go.
        prune_media(&media, &sample_session(), &dir.0.join("no-such-folder"));
        assert!(
            !media.join(unnamed).exists(),
            "an unused clip was kept with no kept drafts"
        );
        assert!(
            !media.join(named).exists(),
            "an unused clip was kept with no kept drafts"
        );
    }

    #[test]
    fn a_save_keeps_the_clips_a_kept_draft_still_names() {
        let dir = crate::movie_export::TempDir::new("recovery-prune-kept").unwrap();
        let media = dir.0.join("media");
        let kept_drafts = dir.0.join("kept");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::create_dir_all(&kept_drafts).unwrap();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).unwrap();
        std::fs::write(media.join(&clip.id), &*clip.bytes).unwrap();
        let kept = kept_drafts.join("Unreadable recovered draft.recovered");
        std::fs::write(&kept, format!("journal naming {}", clip.id)).unwrap();

        prune_media(&media, &sample_session(), &kept_drafts);
        assert!(
            media.join(&clip.id).is_file(),
            "a save removed a clip that a kept draft names"
        );

        std::fs::remove_file(&kept).unwrap();
        prune_media(&media, &sample_session(), &kept_drafts);
        assert!(!media.join(&clip.id).exists());
    }

    #[test]
    fn a_save_does_not_read_again_a_clip_copy_it_has_already_verified() {
        let dir = crate::movie_export::TempDir::new("recovery-reads").unwrap();
        let media = dir.0.join("media");
        let mut session = sample_session();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).unwrap();
        session.set_soundtrack(Some(clip.clone()));
        payload_in(&media, &session, None).unwrap();

        CLIP_READS.with(|reads| reads.set(0));
        payload_in(&media, &session, None).unwrap();
        assert_eq!(
            CLIP_READS.with(std::cell::Cell::get),
            0,
            "a save read a verified clip copy again"
        );
        assert_eq!(std::fs::read(media.join(&clip.id)).unwrap(), *clip.bytes);
    }

    #[test]
    fn a_corrupt_copy_of_the_same_length_is_replaced_before_a_save_relies_on_it() {
        let dir = crate::movie_export::TempDir::new("recovery-sibling").unwrap();
        let media = dir.0.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let mut session = sample_session();
        let clip = loom_present_core::MediaAsset::from_bytes("a.mp3", vec![7; 64]).unwrap();
        session.set_soundtrack(Some(clip.clone()));
        // Same length as the clip, different bytes.
        std::fs::write(media.join(&clip.id), vec![9u8; 64]).unwrap();

        payload_in(&media, &session, None).unwrap();
        assert_eq!(
            std::fs::read(media.join(&clip.id)).unwrap(),
            *clip.bytes,
            "a corrupt copy of the same length was kept"
        );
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
