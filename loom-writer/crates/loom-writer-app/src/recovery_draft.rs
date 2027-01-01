//! A recovery draft: a Writer document plus the saved file it was edited from.
//!
//! The live recovery slot holds one draft at a time. Drafts that a later launch
//! displaces (another file was opened) are kept in a quarantine beside the slot,
//! one recovery store per draft, so they are never overwritten or deleted without
//! an explicit discard.

use loom_production::snapshot::SnapshotRecovery;
use loom_writer_core::WriterDocument;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Application id of the Writer recovery store. The macro in `recovery.rs`
/// takes the same literal.
const APPLICATION_ID: &str = "org.loom.writer";

/// Schema of the native package stored in a draft. Matches `recovery.rs`.
const PACKAGE_SCHEMA: &str = "loom.writer.package/1";

/// First line of a draft that records its file. A payload without it is a bare
/// package written before drafts recorded their paths.
const DRAFT_HEADER: &[u8] = b"LOOM-WRITER-DRAFT/1\n";

/// First line of a draft that also records the identity of its document. The
/// identity is what ties a draft to its document; the file path alone does not.
const DRAFT_HEADER_V2: &[u8] = b"LOOM-WRITER-DRAFT/2\n";

/// A recovered draft and the saved file it was being edited from, if any.
#[derive(Clone)]
pub(crate) struct RecoveredDraft {
    pub(crate) document: WriterDocument,
    pub(crate) source: Option<PathBuf>,
}

impl RecoveredDraft {
    /// Decode a stored payload. A payload that cannot be read yields `None`.
    pub(crate) fn from_payload(payload: &[u8]) -> Option<Self> {
        let (source, identity, package) = decode(payload)?;
        let mut document = loom_writer_core::load_document(package).ok()?;
        match identity {
            Some(identity) => document.id = identity,
            // A draft from an older build names no document: it restores as a
            // document of its own, so its later drafts cannot match another's.
            None => identify(&mut document),
        }
        Some(Self { document, source })
    }

    /// Whether this draft belongs to the launch: any draft on a plain launch, and
    /// only a draft of the same file when a file is opened.
    pub(crate) fn belongs_to(&self, open: Option<&Path>) -> bool {
        match open {
            None => true,
            Some(path) => self
                .source
                .as_deref()
                .is_some_and(|source| same_file(source, path)),
        }
    }

    /// The name the window uses for this draft.
    pub(crate) fn name(&self) -> String {
        crate::file_title::display_title(self.source.as_deref(), &self.document.title)
    }

    pub(crate) fn is_clean_against_source(&self) -> bool {
        match &self.source {
            Some(path) => crate::save_flow::load_file(path)
                .is_ok_and(|on_disk| self.document.same_content_as(&on_disk)),
            None => {
                let WriterDocument {
                    id: _,
                    title,
                    page,
                    header_footer,
                    layout_settings,
                    comments,
                    tracked_changes,
                    hyperlinks: _,
                    bookmarks: _,
                    blocks,
                    footnotes,
                    selection: _,
                } = &self.document;
                let empty_blocks = match blocks.as_slice() {
                    [] => true,
                    [block] => {
                        *block == loom_writer_core::RichBlock::new(block.id, "paragraph", "")
                    }
                    _ => false,
                };
                matches!(title.as_str(), "Untitled" | "Untitled Document")
                    && *page == Default::default()
                    && *header_footer == Default::default()
                    && layout_settings.is_default()
                    && comments.is_empty()
                    && footnotes.is_empty()
                    && *tracked_changes == loom_writer_core::TrackedChanges::default()
                    && empty_blocks
            }
        }
    }
}

/// Wrap a package with the file it belongs to and the identity of its document.
/// A path that is not valid UTF-8 is recorded without a file: the draft still
/// restores, it just has no name.
pub(crate) fn encode(source: Option<&Path>, identity: &str, package: &[u8]) -> Vec<u8> {
    let path = source.and_then(Path::to_str).unwrap_or("");
    let mut payload = Vec::with_capacity(
        DRAFT_HEADER_V2.len() + 32 + path.len() + identity.len() + package.len(),
    );
    payload.extend_from_slice(DRAFT_HEADER_V2);
    payload.extend_from_slice(format!("{}\n{}\n", path.len(), identity.len()).as_bytes());
    payload.extend_from_slice(path.as_bytes());
    payload.extend_from_slice(identity.as_bytes());
    payload.extend_from_slice(package);
    payload
}

/// Split a stored payload into its source path, its document identity and its
/// package bytes. A draft written before identities were recorded has none, and
/// an identity that is not in the form this build issues is treated as none.
pub(crate) fn decode(payload: &[u8]) -> Option<(Option<PathBuf>, Option<String>, &[u8])> {
    if let Some(rest) = payload.strip_prefix(DRAFT_HEADER_V2) {
        let (path_length, rest) = take_length(rest)?;
        let (identity_length, rest) = take_length(rest)?;
        if rest.len() < path_length.checked_add(identity_length)? {
            return None;
        }
        let (path, rest) = rest.split_at(path_length);
        let (identity, package) = rest.split_at(identity_length);
        let source = path_from(path)?;
        let identity = std::str::from_utf8(identity)
            .ok()
            .filter(|identity| is_identity(identity))
            .map(str::to_owned);
        return Some((source, identity, package));
    }
    let Some(rest) = payload.strip_prefix(DRAFT_HEADER) else {
        return Some((None, None, payload));
    };
    let (path_length, rest) = take_length(rest)?;
    if rest.len() < path_length {
        return None;
    }
    let (path, package) = rest.split_at(path_length);
    Some((path_from(path)?, None, package))
}

/// Reads one decimal length line, and returns it with the bytes after it.
fn take_length(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let newline = bytes.iter().position(|byte| *byte == b'\n')?;
    let length = std::str::from_utf8(&bytes[..newline]).ok()?.parse().ok()?;
    Some((length, &bytes[newline + 1..]))
}

/// The source path a header records: none for an empty field.
fn path_from(bytes: &[u8]) -> Option<Option<PathBuf>> {
    if bytes.is_empty() {
        return Some(None);
    }
    Some(Some(PathBuf::from(std::str::from_utf8(bytes).ok()?)))
}

/// Prefix of every document identity this build issues.
const IDENTITY_PREFIX: &str = "doc-";

/// A new identity for a document. Identities are unique across launches and
/// processes: time, a counter and the process id make each one distinct.
pub(crate) fn fresh_identity() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    format!(
        "{IDENTITY_PREFIX}{nanos:x}-{sequence:x}-{:x}",
        std::process::id()
    )
}

/// Whether `identity` has the form `fresh_identity` issues. Ids of documents that
/// an older build wrote (such as `untitled` or `imported-doc`) do not, and are not
/// shared between documents, so they are never trusted to name one.
pub(crate) fn is_identity(identity: &str) -> bool {
    identity.strip_prefix(IDENTITY_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    })
}

/// Gives a document an identity of its own, unless it already carries one this
/// build issued. Every document that becomes the open document goes through here.
pub(crate) fn identify(document: &mut WriterDocument) {
    if !is_identity(&document.id) {
        document.id = fresh_identity();
    }
}

/// Whether two paths name the same file, allowing for links and spelling.
pub(crate) fn same_file(left: &Path, right: &Path) -> bool {
    let canonical =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    left == right || canonical(left) == canonical(right)
}

/// Directory of kept drafts. It is a sibling of the live slot's directory, so
/// clearing the slot cannot touch a kept draft.
pub(crate) fn quarantine_root() -> Result<PathBuf, String> {
    let state = loom_production::snapshot::application_state_directory(APPLICATION_ID)
        .map_err(|error| error.to_string())?;
    Ok(state.with_file_name(format!("{APPLICATION_ID}-quarantine")))
}

/// Entries of the kept-draft directory, newest first. Unreadable entries are
/// still listed, so they are never removed by accident.
pub(crate) fn kept_entries(root: &Path) -> Vec<PathBuf> {
    let Ok(listing) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut entries: Vec<PathBuf> = listing
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    entries.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
    entries
}

#[cfg(test)]
#[path = "m3_persistence_tests.rs"]
mod m3_persistence_tests;

#[cfg(test)]
#[path = "recovery_docx_tests.rs"]
mod recovery_docx_tests;

#[cfg(test)]
#[path = "recovery_retirement_tests.rs"]
mod recovery_retirement_tests;

/// The payload one kept entry holds, if it holds one.
pub(crate) fn read_kept(entry: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut store = SnapshotRecovery::open_at(entry).map_err(|error| error.to_string())?;
    Ok(store.take_restored_payload())
}

/// Keep a payload that a launch displaced. The copy is durable when this returns;
/// an identical copy that is already kept is not written twice.
pub(crate) fn keep(root: &Path, payload: &[u8]) -> Result<(), String> {
    for entry in kept_entries(root) {
        if read_kept(&entry).ok().flatten().as_deref() == Some(payload) {
            return Ok(());
        }
    }
    std::fs::create_dir_all(root).map_err(|error| format!("create {}: {error}", root.display()))?;
    let entry = new_entry(root)?;
    let mut store = SnapshotRecovery::open_at(&entry).map_err(|error| error.to_string())?;
    store
        .checkpoint(PACKAGE_SCHEMA, payload.to_vec())
        .map_err(|error| error.to_string())
}

/// Entries of the kept root, newest first. A missing root holds none. Any other
/// failure to list it, or to inspect an entry, is an error: a caller must never
/// mistake an unreadable quarantine for an empty one.
pub(crate) fn try_kept_entries(root: &Path) -> Result<Vec<PathBuf>, String> {
    let listing = match std::fs::read_dir(root) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "could not list kept drafts in {}: {error}",
                root.display()
            ))
        }
    };
    let mut entries = Vec::new();
    for entry in listing {
        let path = entry
            .map_err(|error| format!("could not list kept drafts in {}: {error}", root.display()))?
            .path();
        let metadata = std::fs::metadata(&path)
            .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
        if metadata.is_dir() {
            entries.push(path);
        }
    }
    entries.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
    Ok(entries)
}

/// The lock file that serializes retirements, and the startup sweep, between Writer
/// processes that share a quarantine. It sits beside the quarantine, as the
/// retiring directory does.
fn retirement_lock_path(root: &Path) -> PathBuf {
    let name = root.file_name().map_or_else(
        || "quarantine".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    root.with_file_name(format!("{name}-retirement.lock"))
}

/// Exclusive, cross-process ownership of the kept drafts of one quarantine. It is
/// held from the moment a retirement sets drafts aside until it commits or is
/// abandoned, and by the startup sweep while it returns interrupted entries. The
/// lock is released when the value is dropped, including when a process exits.
pub(crate) struct RetirementLock {
    /// Keeps the file open, and so the lock, for the value's lifetime.
    _file: File,
}

/// Waits for the retirement lock of `root`, then holds it.
pub(crate) fn lock_retirements(root: &Path) -> Result<RetirementLock, String> {
    lock_retirements_within(root, RETIREMENT_LOCK_WAIT)
}

/// The refusal for a retirement lock held by another window past the wait.
pub(crate) fn retirement_busy_message(path: &Path) -> String {
    format!(
        "{RETIREMENT_BUSY}; try again in a moment ({})",
        path.display()
    )
}

/// Whether a startup or write error was the transient busy refusal above.
/// Whether `error` is the busy refusal itself. The message is produced at the start of
/// the text, so a path or other error that merely contains the sentence is not busy.
pub(crate) fn is_retirement_busy(error: &str) -> bool {
    error.starts_with(RETIREMENT_BUSY)
}

const RETIREMENT_BUSY: &str =
    "another Writer window is changing protection or recovery for these drafts";

/// How long a retirement waits for another process's lock before it is refused.
const RETIREMENT_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Holds the retirement lock of `root`, waiting at most `wait` for another process.
pub(crate) fn lock_retirements_within(
    root: &Path,
    wait: std::time::Duration,
) -> Result<RetirementLock, String> {
    let path = retirement_lock_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let deadline = std::time::Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(RetirementLock { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(retirement_busy_message(&path)),
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(format!("could not lock {}: {error}", path.display()))
            }
        }
    }
}

/// The file beside the quarantine that names the documents a window has protected.
/// A window that still holds one of them unprotected reads it under the retirement
/// lock before each checkpoint, so the plaintext draft never reaches the shared store.
fn protection_marker_path(root: &Path) -> PathBuf {
    let name = root.file_name().map_or_else(
        || "quarantine".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    root.with_file_name(format!("{name}-protected"))
}

/// The documents recorded as protected. A missing file records none.
fn marked_sources(root: &Path) -> Result<Vec<PathBuf>, String> {
    let path = protection_marker_path(root);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

/// Records, or forgets, that the document at `source` is protected. The caller holds
/// the retirement lock. A path that cannot be written to a draft's source field is not
/// recorded, since no draft of it could be matched.
pub(crate) fn mark_protection(root: &Path, source: &Path, protected: bool) -> Result<(), String> {
    let Some(line) = source.to_str().filter(|line| !line.contains(['\n', '\r'])) else {
        return Ok(());
    };
    let mut marked = marked_sources(root)?;
    marked.retain(|entry| !same_file(entry, source));
    if protected {
        marked.push(PathBuf::from(line));
    }
    let path = protection_marker_path(root);
    if marked.is_empty() {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("could not update {}: {error}", path.display())),
        };
    }
    let mut text = String::new();
    for entry in &marked {
        text.push_str(&entry.to_string_lossy());
        text.push('\n');
    }
    // Written beside the marker and renamed over it, so a reader never sees half a list.
    let temporary = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&temporary, text.as_bytes())
        .and_then(|()| std::fs::rename(&temporary, &path))
        .map_err(|error| format!("could not update {}: {error}", path.display()))
}

/// Records a successful save of the document at `path`. An unprotected save clears
/// the protection mark for that path, under the retirement lock: the file now holds
/// plaintext, and a new document saved there must be able to checkpoint. A protected
/// save keeps the mark.
pub(crate) fn record_save_in(root: &Path, path: &Path, protected: bool) -> Result<(), String> {
    if protected {
        return Ok(());
    }
    let _lock = lock_retirements(root)?;
    mark_protection(root, path, false)
}

/// The refusal for a checkpoint of a document another window protected.
const PROTECTED_ELSEWHERE: &str =
    "the document was password-protected in another Writer window, so its unsaved changes are \
     not written to crash recovery in the clear. Save As to keep your work";

/// Takes the retirement lock of `root` and refuses the checkpoint `payload` when its
/// document was protected. The caller holds the returned lock through the write, so a
/// protection change in another window cannot land between the check and the write.
pub(crate) fn checkpoint_guard(root: &Path, payload: &[u8]) -> Result<RetirementLock, String> {
    let lock = lock_retirements(root)?;
    if let Some((Some(source), _, _)) = decode(payload) {
        if marked_sources(root)?
            .iter()
            .any(|marked| same_file(marked, &source))
        {
            return Err(PROTECTED_ELSEWHERE.into());
        }
    }
    Ok(lock)
}

/// The directory that retirements move kept drafts into while a protection change
/// is decided. A sibling of the quarantine, so nothing in it is offered on launch.
/// The folder a retirement's set-aside entries are renamed into at its commit point.
fn committed_root(root: &Path) -> PathBuf {
    let name = root.file_name().map_or_else(
        || "quarantine".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    root.with_file_name(format!("{name}-retired"))
}

fn aside_root(root: &Path) -> PathBuf {
    let name = root.file_name().map_or_else(
        || "quarantine".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    root.with_file_name(format!("{name}-retiring"))
}

/// Kept drafts moved out of the quarantine by rename while a protection change is
/// decided. `commit` makes the change final with one rename; `restore` returns the
/// entries to the quarantine under their own names. Nothing is deleted before the
/// commit point, so a failure or a crash in between loses nothing.
pub(crate) struct SetAside {
    root: PathBuf,
    aside: PathBuf,
    /// Names of the kept entries now in `aside`.
    moved: Vec<String>,
    /// A copy of the open document, kept so a refused change still has its
    /// newest state in the quarantine. It is discarded last.
    backup: Option<String>,
    /// Kept drafts of the same file that were not set aside because they carry no
    /// document identity. They stay in the quarantine unencrypted, so they are reported.
    pub(crate) kept_unidentified: usize,
}

impl SetAside {
    /// Nothing set aside yet, for a document that has no source file to match.
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            aside: aside_root(root),
            moved: Vec::new(),
            backup: None,
            kept_unidentified: 0,
        }
    }

    /// Store `payload` beside the set-aside drafts as a backup of the open document.
    pub(crate) fn add_backup(&mut self, payload: &[u8]) -> Result<(), String> {
        std::fs::create_dir_all(&self.aside)
            .map_err(|error| format!("create {}: {error}", self.aside.display()))?;
        let entry = new_entry(&self.aside)?;
        let stored = SnapshotRecovery::open_at(&entry)
            .map_err(|error| error.to_string())
            .and_then(|mut store| {
                store
                    .checkpoint(PACKAGE_SCHEMA, payload.to_vec())
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = stored {
            let _ = std::fs::remove_dir_all(&entry);
            return Err(error);
        }
        self.backup = entry
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        Ok(())
    }

    /// Return every set-aside entry to the quarantine, under a free name. The
    /// quarantine is created first when it does not exist yet: a retirement can
    /// fail before anything was kept there.
    pub(crate) fn restore(self) -> Result<(), String> {
        if self.moved.is_empty() && self.backup.is_none() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.root)
            .map_err(|error| format!("create {}: {error}", self.root.display()))?;
        let mut failures = Vec::new();
        for name in self.moved.iter().chain(self.backup.iter()) {
            let from = self.aside.join(name);
            let to = free_name(&self.root, name);
            if let Err(error) = std::fs::rename(&from, &to) {
                failures.push(format!("{}: {error}", from.display()));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "could not return kept drafts to {}: {}",
                self.root.display(),
                failures.join("; ")
            ))
        }
    }

    /// Makes the retirement final, or hands every entry back. `clear` clears the live
    /// slot, and `apply` changes the protection state; it cannot fail. Before the commit
    /// point, a failure returns each entry to the quarantine under its own name, so
    /// the order and contents of the drafts are kept. The commit point is one rename of
    /// the set-aside folder to the committed name, and startup deletes that folder. A
    /// deletion that fails after the commit point is not a refusal: the change has
    /// happened, and the next launch deletes what is left.
    pub(crate) fn commit(
        self,
        clear: impl FnOnce() -> Result<(), String>,
        apply: impl FnOnce(),
    ) -> Result<(), String> {
        if let Err(error) = clear() {
            return Err(self.hand_back(error));
        }
        let committed = committed_root(&self.root);
        if self.aside.exists() {
            if let Err(error) = std::fs::rename(&self.aside, &committed) {
                return Err(self.hand_back(format!("could not commit the retirement: {error}")));
            }
        }
        apply();
        if committed.exists() {
            if let Err(error) = std::fs::remove_dir_all(&committed) {
                eprintln!(
                    "Writer could not delete retired drafts in {}; the next launch deletes them: {error}",
                    committed.display()
                );
            }
        }
        Ok(())
    }

    /// Returns every entry to the quarantine and names the failure, and any failure of that.
    fn hand_back(self, error: String) -> String {
        match self.restore() {
            Ok(()) => error,
            Err(restore) => format!("{error}; {restore}"),
        }
    }

    /// Number of kept entries set aside, the backup included.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.moved.len() + usize::from(self.backup.is_some())
    }
}

/// Move every kept entry that document `identity` kept from `file` out of the
/// quarantine. A document that was never saved matches the drafts it kept without
/// a file. Drafts of other files, and of other documents at the same path, stay.
/// A listing or inspection failure is an error, and nothing is moved when one occurs.
pub(crate) fn set_aside_kept_of(
    root: &Path,
    file: Option<&Path>,
    identity: Option<&str>,
) -> Result<SetAside, String> {
    let mut matching = Vec::new();
    let mut unidentified = 0;
    for entry in try_kept_entries(root)? {
        let Some(payload) = read_kept(&entry)? else {
            continue;
        };
        let (source, kept_identity, _) = decode(&payload).ok_or_else(|| {
            format!(
                "kept draft {} cannot be read; its file is unknown",
                entry.display()
            )
        })?;
        // A draft is the document's only when it was kept by that document. A draft
        // with no identity, from an older build, is never matched, so it is kept.
        let held_by_document = identity.is_some() && kept_identity.as_deref() == identity;
        let same_place = match (&source, file) {
            (Some(source), Some(file)) => same_file(source, file),
            (None, None) => true,
            _ => false,
        };
        if held_by_document && same_place {
            matching.push(entry);
        } else if kept_identity.is_none() && same_place {
            unidentified += 1;
        }
    }
    let mut set_aside = SetAside::new(root);
    set_aside.kept_unidentified = unidentified;
    if matching.is_empty() {
        return Ok(set_aside);
    }
    std::fs::create_dir_all(&set_aside.aside)
        .map_err(|error| format!("create {}: {error}", set_aside.aside.display()))?;
    for entry in matching {
        let Some(name) = entry
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let to = set_aside.aside.join(&name);
        if let Err(error) = std::fs::rename(&entry, &to) {
            let message = format!("could not retire {}: {error}", entry.display());
            return Err(match set_aside.restore() {
                Ok(()) => message,
                Err(restore) => format!("{message}; {restore}"),
            });
        }
        set_aside.moved.push(name);
    }
    Ok(set_aside)
}

/// Return the entries of an interrupted retirement to the quarantine. A retirement
/// that stopped after it moved drafts aside, and before it deleted them, leaves
/// them in the sibling directory, which startup and later retirements do not
/// otherwise read. Each entry keeps its contents, under a free name when needed,
/// so nothing is deleted or overwritten here. A failure is returned, and the
/// caller must then refuse to continue.
pub(crate) fn recover_interrupted(root: &Path, _lock: &RetirementLock) -> Result<usize, String> {
    // A retirement that passed its commit point is complete: its drafts are deleted.
    let committed = committed_root(root);
    if committed.exists() {
        std::fs::remove_dir_all(&committed).map_err(|error| {
            format!(
                "could not delete retired drafts in {}: {error}",
                committed.display()
            )
        })?;
    }
    let aside = aside_root(root);
    let listing = match std::fs::read_dir(&aside) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => {
            return Err(format!(
                "could not list interrupted retirements in {}: {error}",
                aside.display()
            ))
        }
    };
    let mut moved = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| {
            format!(
                "could not list interrupted retirements in {}: {error}",
                aside.display()
            )
        })?;
        moved.push(entry.file_name().to_string_lossy().into_owned());
    }
    let count = moved.len();
    SetAside {
        root: root.to_path_buf(),
        aside,
        moved,
        backup: None,
        kept_unidentified: 0,
    }
    .restore()?;
    Ok(count)
}

/// A name under `root` that is not taken, based on `name`.
fn free_name(root: &Path, name: &str) -> PathBuf {
    let first = root.join(name);
    if !first.exists() {
        return first;
    }
    (1..)
        .map(|index| root.join(format!("{name}-{index}")))
        .find(|candidate| !candidate.exists())
        .unwrap_or(first)
}

/// Remove one kept entry: its draft is live again, or the user discarded it.
pub(crate) fn remove_kept(entry: &Path) -> Result<(), String> {
    let store = SnapshotRecovery::open_at(entry).map_err(|error| error.to_string())?;
    store.clear().map_err(|error| error.to_string())?;
    let _ = std::fs::remove_dir_all(entry);
    Ok(())
}

/// Create a new, empty entry. The name sorts by creation time.
fn new_entry(root: &Path) -> Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    for _ in 0..1000 {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let entry = root.join(format!("{millis:020}-{sequence:08}"));
        match std::fs::create_dir(&entry) {
            Ok(()) => return Ok(entry),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("create {}: {error}", entry.display())),
        }
    }
    Err("could not name a new kept draft".into())
}
