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

/// A recovered draft and the saved file it was being edited from, if any.
#[derive(Clone)]
pub(crate) struct RecoveredDraft {
    pub(crate) document: WriterDocument,
    pub(crate) source: Option<PathBuf>,
}

impl RecoveredDraft {
    /// Decode a stored payload. A payload that cannot be read yields `None`.
    pub(crate) fn from_payload(payload: &[u8]) -> Option<Self> {
        let (source, package) = decode(payload)?;
        let document = loom_writer_core::load_document(package).ok()?;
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

/// Wrap a package with the file it belongs to. A path that is not valid UTF-8
/// is recorded without a file: the draft still restores, it just has no name.
pub(crate) fn encode(source: Option<&Path>, package: &[u8]) -> Vec<u8> {
    let path = source.and_then(Path::to_str).unwrap_or("");
    let mut payload = Vec::with_capacity(DRAFT_HEADER.len() + 24 + path.len() + package.len());
    payload.extend_from_slice(DRAFT_HEADER);
    payload.extend_from_slice(format!("{}\n", path.len()).as_bytes());
    payload.extend_from_slice(path.as_bytes());
    payload.extend_from_slice(package);
    payload
}

/// Split a stored payload into its source path and its package bytes.
pub(crate) fn decode(payload: &[u8]) -> Option<(Option<PathBuf>, &[u8])> {
    let Some(rest) = payload.strip_prefix(DRAFT_HEADER) else {
        return Some((None, payload));
    };
    let newline = rest.iter().position(|byte| *byte == b'\n')?;
    let length: usize = std::str::from_utf8(&rest[..newline]).ok()?.parse().ok()?;
    let body = &rest[newline + 1..];
    if body.len() < length {
        return None;
    }
    let (path, package) = body.split_at(length);
    let source = if length == 0 {
        None
    } else {
        Some(PathBuf::from(std::str::from_utf8(path).ok()?))
    };
    Some((source, package))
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

// Test seam: after this many successful deletions, the next `remove_kept` fails.
#[cfg(test)]
thread_local! {
    pub(crate) static REMOVALS_BEFORE_FAILURE: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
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

/// The directory that retirements move kept drafts into while a protection change
/// is decided. A sibling of the quarantine, so nothing in it is offered on launch.
fn aside_root(root: &Path) -> PathBuf {
    let name = root.file_name().map_or_else(
        || "quarantine".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    root.with_file_name(format!("{name}-retiring"))
}

/// Kept drafts moved out of the quarantine while a protection change is decided.
/// `restore` returns them to the quarantine; `discard` deletes them once the
/// change has succeeded. Either way nothing is lost on a failure in between.
pub(crate) struct SetAside {
    root: PathBuf,
    aside: PathBuf,
    /// Names of the kept entries now in `aside`.
    moved: Vec<String>,
    /// A copy of the open document, kept so a refused change still has its
    /// newest state in the quarantine. It is discarded last.
    backup: Option<String>,
}

impl SetAside {
    /// Nothing set aside yet, for a document that has no source file to match.
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            aside: aside_root(root),
            moved: Vec::new(),
            backup: None,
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

    /// Delete the set-aside drafts. Any that cannot be deleted go back to the
    /// quarantine, and the backup is deleted only when nothing else failed. A draft
    /// deleted before a failure is kept again from the payload read before its deletion,
    /// so a failed discard never loses a draft that it had already deleted.
    pub(crate) fn discard(mut self) -> Result<usize, String> {
        let names = std::mem::take(&mut self.moved);
        let count = names.len();
        let mut failures = Vec::new();
        let mut cleared: Vec<Vec<u8>> = Vec::new();
        let mut remaining = SetAside {
            root: self.root.clone(),
            aside: self.aside.clone(),
            moved: Vec::new(),
            backup: None,
        };
        for name in names {
            let entry = self.aside.join(&name);
            // Read first: an entry that cannot be read is not deleted.
            let payload = match read_kept(&entry) {
                Ok(payload) => payload,
                Err(error) => {
                    failures.push(error);
                    remaining.moved.push(name);
                    continue;
                }
            };
            match remove_kept(&entry) {
                Ok(()) => cleared.extend(payload),
                Err(error) => {
                    failures.push(error);
                    remaining.moved.push(name);
                }
            }
        }
        if let Some(backup) = self.backup.take() {
            if failures.is_empty() {
                if let Err(error) = remove_kept(&self.aside.join(&backup)) {
                    failures.push(error);
                    remaining.backup = Some(backup);
                }
            } else {
                remaining.backup = Some(backup);
            }
        }
        if failures.is_empty() {
            return Ok(count);
        }
        let message = failures.join("; ");
        let mut problems = Vec::new();
        if let Err(restore) = remaining.restore() {
            problems.push(restore);
        }
        for payload in &cleared {
            if let Err(error) = keep(&self.root, payload) {
                problems.push(error);
            }
        }
        if problems.is_empty() {
            Err(message)
        } else {
            Err(format!("{message}; {}", problems.join("; ")))
        }
    }
}

/// Move every kept entry whose draft was edited from `file` out of the quarantine.
/// Drafts of other files stay. A listing or inspection failure is an error, and
/// nothing is moved when one occurs.
pub(crate) fn set_aside_kept_of(root: &Path, file: &Path) -> Result<SetAside, String> {
    let mut matching = Vec::new();
    for entry in try_kept_entries(root)? {
        let Some(payload) = read_kept(&entry)? else {
            continue;
        };
        let (source, _) = decode(&payload).ok_or_else(|| {
            format!(
                "kept draft {} cannot be read; its file is unknown",
                entry.display()
            )
        })?;
        if source.is_some_and(|source| same_file(&source, file)) {
            matching.push(entry);
        }
    }
    let mut set_aside = SetAside::new(root);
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
    #[cfg(test)]
    if REMOVALS_BEFORE_FAILURE.with(|removals| match removals.get() {
        Some(0) => true,
        Some(remaining) => {
            removals.set(Some(remaining - 1));
            false
        }
        None => false,
    }) {
        return Err(format!("could not remove {} (injected)", entry.display()));
    }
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
