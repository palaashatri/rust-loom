//! `loom-storage` provides crash-resilient, transactional local storage primitives:
//! atomic file writes via unique temporary files, directory syncing, timestamp-aware
//! autosave management, failure injection, and append-only recovery journaling with
//! torn-tail self-healing and interior corruption detection.
//!
//! # `atomic_write` destination semantics
//!
//! The destination path is resolved before staging, so a save never silently
//! changes what the caller's path points at:
//!
//! | Destination | Semantics |
//! |---|---|
//! | Symlink (chain, relative, or dangling) | The final target is resolved manually (up to 40 hops, so loops and dangling links are handled without `canonicalize`). The temporary file is staged in the *target's* directory and renamed over the target; the symlink itself survives pointing at the updated content. A dangling link creates its target, creating the target's parent directories if needed (this crate has always created missing parent directories). A loop beyond 40 hops fails with [`StorageError::UnsafePath`]. |
//! | Existing regular file | On Unix the existing mode bits (`mode & 0o7777`, including setuid/sticky) are copied onto the staged file after its bytes are written and before it is synced and renamed, so a `0600` file stays private. On Windows the existing file is replaced through `ReplaceFileW`. A brand-new file keeps the default `0666 & umask` mode. |
//! | Hard-linked file (`nlink > 1`) | A rename would split the link group (other names would keep the old inode). Instead the file is rewritten in place (truncate, write, sync), preserving the inode so every name sees the new content. Crash safety is degraded for this case only: a crash or power loss mid-write can leave the file empty or partial, unlike the staged rename path. |
//! | Read-only existing file | Refused with an I/O error before any staging or mutation (Unix: no write bits set; Windows: read-only attribute). |
//! | Non-regular destination (directory, device such as `/dev/null` or `/dev/stdout`, FIFO, socket, or a symlink resolving to one) | Refused with [`StorageError::UnsafePath`] before staging. A device or FIFO is never renamed over. |
//! | Ownership / timestamps | Ownership (`chown`) is not attempted: a renamed-over file is owned by the process's effective uid/gid and may differ from the replaced file's owner. `atime`/`mtime` update naturally from the write. |

#![deny(unsafe_code)]
#![warn(missing_docs)]

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_replace;

mod in_place;

use loom_package::zip::sha256;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Result shorthand for storage operations.
pub type Result<T> = std::result::Result<T, StorageError>;

/// Storage error variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    /// Filesystem I/O failure.
    Io(String),
    /// Target path is unsafe or disallowed.
    UnsafePath(String),
    /// Required file path is missing.
    NoPath,
    /// Data integrity corruption detected in storage/journal.
    Corruption(String),
    /// Injected failure for testing.
    InjectedFailure(&'static str),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::UnsafePath(p) => write!(f, "unsafe path: {p}"),
            Self::NoPath => write!(f, "no path specified"),
            Self::Corruption(c) => write!(f, "data corruption: {c}"),
            Self::InjectedFailure(fp) => write!(f, "injected failure at: {fp}"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<std::io::Error> for StorageError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// Check if a path is absolute.
pub fn is_absolute_path(p: &Path) -> bool {
    #[cfg(windows)]
    {
        p.is_absolute() || p.has_root()
    }
    #[cfg(not(windows))]
    {
        p.is_absolute()
    }
}

/// Path safety check ensuring relative path does not escape sandbox via `..`.
pub fn is_safe_storage_path(p: &Path) -> bool {
    if p.is_absolute() {
        return false;
    }
    for comp in p.components() {
        if let std::path::Component::ParentDir = comp {
            return false;
        }
    }
    true
}

/// Failure injection point for testing persistence boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailPoint {
    /// Fail before temporary file creation.
    BeforeTempCreate,
    /// Fail during data write to temporary file.
    DuringWrite,
    /// Fail before syncing temporary file to disk.
    BeforeSync,
    /// Fail before atomic rename/replace.
    BeforeRename,
    /// Fail before writing a recovery-journal entry.
    JournalBeforeWrite,
    /// Write half of a recovery-journal entry, then fail.
    JournalPartialWrite,
    /// Fail before syncing a recovery-journal entry.
    JournalBeforeSync,
    /// Write half a journal record, then fail to truncate the failed tail.
    JournalPartialWriteRollbackTruncate,
    /// Write half a journal record, truncate it, then fail to sync the rollback.
    JournalPartialWriteRollbackSync,
    /// Fail when an in-place write tries to restore the destination from its recovery copy.
    RestoreFromBackup,
}

thread_local! {
    static FAIL_POINT: std::cell::Cell<Option<FailPoint>> = const { std::cell::Cell::new(None) };
}

/// Set an active failure point for deterministic testing on the current thread.
pub fn set_fail_point(fp: Option<FailPoint>) {
    FAIL_POINT.with(|cell| cell.set(fp));
}

fn check_fail_point(fp: FailPoint) -> Result<()> {
    let active = FAIL_POINT.with(|cell| cell.get());
    if active == Some(fp) {
        return Err(StorageError::InjectedFailure(match fp {
            FailPoint::BeforeTempCreate => "BeforeTempCreate",
            FailPoint::DuringWrite => "DuringWrite",
            FailPoint::BeforeSync => "BeforeSync",
            FailPoint::BeforeRename => "BeforeRename",
            FailPoint::JournalBeforeWrite => "JournalBeforeWrite",
            FailPoint::JournalPartialWrite => "JournalPartialWrite",
            FailPoint::JournalBeforeSync => "JournalBeforeSync",
            FailPoint::JournalPartialWriteRollbackTruncate => "JournalRollbackTruncate",
            FailPoint::JournalPartialWriteRollbackSync => "JournalRollbackSync",
            FailPoint::RestoreFromBackup => "RestoreFromBackup",
        }));
    }
    Ok(())
}

fn active_fail_point() -> Option<FailPoint> {
    FAIL_POINT.with(|cell| cell.get())
}

/// Writes `data` to `path`, preserving the destination's identity.
///
/// The final destination is resolved first (see the crate-level semantics
/// table): a symlink destination is followed to its ultimate target and the
/// link itself is left in place, permissions of an existing regular file are
/// carried onto the replacement, a hard-linked file is rewritten in place so
/// its link group keeps sharing one inode, and a non-regular destination
/// (directory, device, FIFO, socket) is refused rather than replaced.
///
/// On Windows, an existing destination is replaced through the recoverable replacement path.
///
/// # Errors
/// Returns an error if resolving the destination, creating the (target's)
/// parent or temporary file, writing or syncing the data, or replacing the
/// destination fails, if the destination is read-only, if it is not a regular
/// file, or if symlink resolution loops.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    write_atomic(path, data, None)
}

/// Like `atomic_write`, but `guard` sees an open handle to the file the
/// replacement would replace (`None` when there is none), immediately before
/// the replacement and after the new contents are on disk. The handle is opened
/// without blocking and checked to be a regular file. The guard reads only what
/// it needs from it: the storage layer never loads the file. A refusal leaves
/// the destination untouched.
///
/// The guard and the rename are two steps. Another process can still replace
/// the file between them; the guard narrows that window to its own step but
/// does not close it, because POSIX has no compare-and-swap on a path.
pub fn atomic_write_guarded_file(
    path: &Path,
    data: &[u8],
    mut guard: impl FnMut(Option<&mut File>) -> std::result::Result<(), String>,
) -> Result<()> {
    write_atomic(path, data, Some(&mut guard))
}

/// `atomic_write_guarded_file` for tests: the guard sees the destination's bytes.
#[cfg(test)]
pub fn atomic_write_guarded(
    path: &Path,
    data: &[u8],
    mut guard: impl FnMut(Option<&[u8]>) -> std::result::Result<(), String>,
) -> Result<()> {
    atomic_write_guarded_file(path, data, |current| {
        let bytes = match current {
            Some(file) => {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)
                    .map_err(|error| error.to_string())?;
                Some(bytes)
            }
            None => None,
        };
        guard(bytes.as_deref())
    })
}

#[cfg(test)]
thread_local! {
    static BEFORE_HARD_LINK_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

/// Test seam: run `action` once, between the hard-link inspection and the
/// destination check, to simulate the path being replaced in that window.
#[cfg(all(test, unix))]
pub(crate) fn set_before_hard_link_check(action: Box<dyn FnOnce()>) {
    BEFORE_HARD_LINK_CHECK.with(|cell| *cell.borrow_mut() = Some(action));
}

#[cfg(test)]
fn run_before_hard_link_check() {
    if let Some(action) = BEFORE_HARD_LINK_CHECK.with(|cell| cell.borrow_mut().take()) {
        action();
    }
}

/// The guard type `write_atomic` accepts.
type DestinationGuard<'a> = &'a mut dyn FnMut(Option<&mut File>) -> std::result::Result<(), String>;

fn write_atomic(path: &Path, data: &[u8], mut guard: Option<DestinationGuard<'_>>) -> Result<()> {
    // The destination must name a file, but the staging name stays short
    // and independent of it: a 240-byte destination basename would push a
    // derived staging name past the 255-byte component limit.
    path.file_name()
        .ok_or_else(|| StorageError::UnsafePath(path.display().to_string()))?;

    let final_path = resolve_final_path(path)?;
    let parent = final_path
        .parent()
        .ok_or_else(|| StorageError::UnsafePath(final_path.display().to_string()))?;
    // Preserve this crate's long-standing behaviour of creating missing
    // parent directories — now for the *target's* parent, so writing through
    // a dangling symlink creates the target (and its directories).
    fs::create_dir_all(parent)?;

    let existing = existing_destination(&final_path, path)?;

    check_fail_point(FailPoint::BeforeTempCreate)?;

    // A rename would split a hard-link group: every other name would keep
    // the old inode and content. Rewrite in place instead (documented
    // crash-safety trade-off in the crate docs).
    if let Some(existing) = &existing {
        if existing.hard_links > 1 {
            #[cfg(test)]
            run_before_hard_link_check();
            // The guard approves one inode; the in-place write must target
            // that same inode, not whichever file the name points at later.
            match check_destination(&final_path, &mut guard)? {
                Approval::Unguarded => {}
                Approval::Absent => {
                    return Err(StorageError::UnsafePath(format!(
                        "destination '{}' disappeared before the guarded in-place write",
                        final_path.display()
                    )));
                }
                Approval::Present(approved) if !approved_matches(existing, approved) => {
                    return Err(StorageError::UnsafePath(format!(
                        "destination '{}' changed identity between the check and the in-place write",
                        final_path.display()
                    )));
                }
                Approval::Present(_) => {}
            }
            return in_place::write_in_place(&final_path, parent, data, existing);
        }
    }

    let existing_mode = existing.as_ref().and_then(|dest| dest.mode);
    let stage = create_stage(parent)?;

    // Write and sync the payload first. On any failure (including a full
    // volume mid-write) remove the staging entry so no orphan is left
    // behind; the destination has not been touched yet.
    let write_outcome = (|| -> Result<()> {
        let mut file = create_payload(&stage.payload)?;
        check_fail_point(FailPoint::DuringWrite)?;
        file.write_all(data)?;
        file.flush()?;
        // A replaced file keeps its mode. It is applied after the write, so
        // a write cannot clear setuid bits, and before sync/rename. A new
        // file keeps the mode it was created with: the ordinary create mode
        // in `parent`, so the umask and default ACLs apply to the inode that
        // is published.
        if let Some(mode) = existing_mode {
            apply_mode(&file, mode)?;
        }
        check_fail_point(FailPoint::BeforeSync)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_outcome {
        stage.discard();
        return Err(error);
    }

    if let Err(error) = check_fail_point(FailPoint::BeforeRename) {
        stage.discard();
        return Err(error);
    }

    // Re-check right before committing: if the destination was swapped for a
    // symlink or a non-regular file since resolution, renaming would replace
    // that entry instead of the file we resolved. Abort rather than do so.
    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            stage.discard();
            return Err(StorageError::UnsafePath(format!(
                "destination '{}' changed to a non-regular file during write",
                final_path.display()
            )));
        }
    }
    // The guard sees the file that the rename is about to replace.
    if let Err(error) = check_destination(&final_path, &mut guard) {
        stage.discard();
        return Err(error);
    }

    #[cfg(windows)]
    if final_path.exists() {
        // ReplaceFileW keeps the existing target recoverable until replacement
        // succeeds. Its backup path is in the same directory and volume.
        // Replacement/restore failures retain the recovery files for manual
        // recovery; a backup-preparation failure removes the stage inside
        // `replace_existing` before any replacement was attempted.
        windows_replace::replace_existing(&final_path, &stage.payload)?;
    } else {
        // A newly created target has nothing to preserve. The move fails rather
        // than overwriting if another process creates it after the exists check.
        if let Err(error) =
            windows_replace::move_file_without_replacing(&stage.payload, &final_path)
        {
            stage.discard();
            return Err(error.into());
        }
    }

    #[cfg(not(windows))]
    if let Err(error) = fs::rename(&stage.payload, &final_path) {
        stage.discard();
        return Err(error.into());
    }
    stage.remove_dir();

    // Durably sync directory on Unix. An empty parent means the current
    // directory; `File::open("")` would fail and the sync would be skipped.
    #[cfg(unix)]
    {
        let sync_dir: &Path = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let _ = File::open(sync_dir).and_then(|d| d.sync_all());
    }

    Ok(())
}

/// Maximum symlink hops followed while resolving a destination, matching the
/// traditional `MAXSYMLINKS` limit; beyond it the chain is a loop.
const MAX_SYMLINK_HOPS: usize = 40;

/// Resolve `path` through any symlink chain to its final target path.
///
/// Unlike `fs::canonicalize`, this also works for dangling links: relative
/// targets are joined onto the link's parent and missing components are left
/// for the caller (and the OS) to handle. Symlinked *parent* components are
/// not resolved — the OS collapses those identically for the staged sibling
/// and the rename, which is all correctness here needs.
/// Open the destination without waiting for a writer, check that the opened
/// handle is a regular file, and give `guard` that same handle, so the file the
/// guard parses is the file that was checked. A named pipe or device is refused
/// here without blocking the caller.
/// What a guard approved: nothing (no guard), an absent destination, or the
/// inode behind the handle it was given.
enum Approval {
    Unguarded,
    Absent,
    Present(HandleId),
}

fn check_destination(
    final_path: &Path,
    guard: &mut Option<DestinationGuard<'_>>,
) -> Result<Approval> {
    let Some(guard) = guard.as_mut() else {
        return Ok(Approval::Unguarded);
    };
    let mut current = match open_nonblocking(final_path) {
        Ok(file) => {
            if !file.metadata()?.is_file() {
                return Err(StorageError::UnsafePath(format!(
                    "destination '{}' is not a regular file",
                    final_path.display()
                )));
            }
            Some(file)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(StorageError::UnsafePath(format!(
                "destination '{}' cannot be opened for reading, so it cannot be checked before replacement: {error}",
                final_path.display()
            )))
        }
    };
    let approval = match current.as_ref() {
        Some(file) => Approval::Present(handle_id(file)?),
        None => Approval::Absent,
    };
    guard(current.as_mut()).map_err(StorageError::UnsafePath)?;
    Ok(approval)
}

/// The identity of the inode a handle refers to.
#[cfg(unix)]
type HandleId = (u64, u64);
#[cfg(windows)]
type HandleId = (u32, u32, u32);
#[cfg(not(any(unix, windows)))]
type HandleId = ();

#[cfg(unix)]
fn handle_id(file: &File) -> std::io::Result<HandleId> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn handle_id(file: &File) -> std::io::Result<HandleId> {
    let id = windows_replace::handle_identity(file)?;
    Ok((id.volume_serial, id.file_index_high, id.file_index_low))
}

#[cfg(not(any(unix, windows)))]
fn handle_id(_file: &File) -> std::io::Result<HandleId> {
    Ok(())
}

/// Whether the inode the guard approved is the one recorded for the write.
#[cfg(unix)]
fn approved_matches(existing: &ExistingDest, approved: HandleId) -> bool {
    (existing.dev, existing.ino) == approved
}

/// Compare the approved handle's volume and file id with the identity recorded
/// before the guard. `open_pinned_destination` then checks the reopened file.
#[cfg(windows)]
fn approved_matches(existing: &ExistingDest, approved: HandleId) -> bool {
    let id = existing.win_id;
    (id.volume_serial, id.file_index_high, id.file_index_low) == approved
}

#[cfg(not(any(unix, windows)))]
fn approved_matches(_existing: &ExistingDest, _approved: HandleId) -> bool {
    true
}

#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(unix, not(target_os = "linux")))]
const O_NONBLOCK: i32 = 0x0004;

/// Open for reading without waiting for a writer, so a named pipe at the
/// destination cannot stall the caller.
fn open_nonblocking(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        File::open(path)
    }
}

fn resolve_final_path(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    let mut hops = 0_usize;
    loop {
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(current);
            }
            Err(error) => return Err(error.into()),
        };
        if !meta.file_type().is_symlink() {
            return Ok(current);
        }
        hops += 1;
        if hops > MAX_SYMLINK_HOPS {
            return Err(StorageError::UnsafePath(format!(
                "too many levels of symbolic links resolving '{}'",
                path.display()
            )));
        }
        let target = fs::read_link(&current)?;
        if target.as_os_str().is_empty() {
            return Err(StorageError::UnsafePath(format!(
                "symlink '{}' has an empty target",
                current.display()
            )));
        }
        current = if is_absolute_path(&target) {
            target
        } else {
            match current.parent() {
                Some(parent) => parent.join(target),
                None => target,
            }
        };
    }
}

/// Facts about an existing regular-file destination needed to preserve it.
struct ExistingDest {
    /// Unix mode bits (`mode & 0o7777`); `None` on non-Unix platforms.
    mode: Option<u32>,
    /// Number of hard links to the destination inode.
    hard_links: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    win_id: windows_replace::WindowsFileIdentity,
}

/// Inspect the resolved destination: `Ok(None)` if it does not exist yet,
/// an error if it is read-only or not a regular file.
fn existing_destination(final_path: &Path, display_path: &Path) -> Result<Option<ExistingDest>> {
    let meta = match fs::symlink_metadata(final_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(StorageError::UnsafePath(format!(
            "destination '{}' is not a regular file",
            display_path.display()
        )));
    }
    if meta.permissions().readonly() {
        return Err(StorageError::Io(format!(
            "destination '{}' is read-only",
            final_path.display()
        )));
    }
    #[cfg(unix)]
    let (dev, ino, hard_links) = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino(), meta.nlink())
    };
    #[cfg(windows)]
    let (win_id, hard_links) = {
        let id = windows_replace::inspect_file(final_path)?;
        (id, u64::from(id.hard_links))
    };
    #[cfg(not(any(unix, windows)))]
    let hard_links = 1_u64;
    Ok(Some(ExistingDest {
        mode: dest_mode(&meta),
        hard_links,
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
        #[cfg(windows)]
        win_id,
    }))
}

#[cfg(unix)]
fn dest_mode(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.mode() & 0o7777)
}

#[cfg(not(unix))]
fn dest_mode(_meta: &fs::Metadata) -> Option<u32> {
    None
}

/// Where a write's payload is staged before it is renamed over the destination.
struct Stage {
    /// The file that receives the bytes.
    payload: PathBuf,
    /// Private directory holding `payload` (Unix only, see [`create_stage`]).
    dir: Option<PathBuf>,
}

impl Stage {
    /// Remove the payload and the staging directory after a failed write.
    fn discard(&self) {
        let _ = fs::remove_file(&self.payload);
        self.remove_dir();
    }

    /// Remove the staging directory once the payload has been renamed out of
    /// it. A failure only leaves an empty directory, which never blocks a
    /// later write.
    fn remove_dir(&self) {
        if let Some(dir) = &self.dir {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// How many fresh names [`create_stage`] tries before giving up.
#[cfg(unix)]
const STAGE_ATTEMPTS: u32 = 64;

/// Reserve a staging location for a write into `parent`.
///
/// On Unix the payload lives in a new directory that is private (0700) from
/// the moment it exists, so nothing else can reach the payload while it is
/// written. `mkdir` never follows a symlink, so an entry already at a name
/// (left by a crash, or planted) fails with `AlreadyExists`. Such an entry is
/// left alone and the next name is tried.
fn create_stage(parent: &Path) -> Result<Stage> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        for _ in 0..STAGE_ATTEMPTS {
            let count = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!(".loom-tmp-{}-{count}", std::process::id()));
            // The mode is set by `mkdir` itself, so the directory is never
            // wider than 0700, and it keeps the set-group-ID bit inherited
            // from `parent` (a later `chmod` to 0700 would clear it).
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    if let Err(error) = ensure_owner_access(&dir) {
                        let _ = fs::remove_dir(&dir);
                        return Err(error.into());
                    }
                    return Ok(Stage {
                        payload: dir.join("payload"),
                        dir: Some(dir),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(StorageError::Io(format!(
            "no free staging name in '{}'",
            parent.display()
        )))
    }
    #[cfg(not(unix))]
    {
        let count = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Ok(Stage {
            payload: parent.join(format!(".loom-tmp-{pid}-{count}-{now}")),
            dir: None,
        })
    }
}

/// Give the owner back any access a restrictive umask took from a new staging
/// directory, leaving every other bit (including set-group-ID) as it is.
#[cfg(unix)]
fn ensure_owner_access(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(dir)?.permissions().mode() & 0o7777;
    if mode & 0o700 == 0o700 {
        return Ok(());
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700))
}

/// Create the payload exclusively. It gets the ordinary create mode; on Unix
/// it is inside a private staging directory until it is renamed.
fn create_payload(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Copy preserved mode bits onto the staged file (Unix only; on Windows the
/// destination is replaced via `ReplaceFileW` and read-only destinations are
/// refused by [`existing_destination`] before staging).
#[cfg(unix)]
fn apply_mode(file: &File, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
    Ok(())
}

#[cfg(not(unix))]
fn apply_mode(_file: &File, _mode: u32) -> Result<()> {
    Ok(())
}

/// Read a file completely into memory.
pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(buf)
}

/// Append torn-tail bytes to the `.rejected` sibling of `journal`.
///
/// The sibling must be a regular file: a symlink is refused rather than
/// followed, and the identity of the opened handle is checked against the
/// path. On Unix, the file is kept owner-only (`0600`), including an existing
/// file, so recovery payloads are not readable by other local users.
fn write_rejected_sidecar(journal: &Path, rejected: &[u8]) -> Result<()> {
    let mut name = journal.as_os_str().to_owned();
    name.push(".rejected");
    let sidecar = PathBuf::from(name);
    if let Ok(meta) = fs::symlink_metadata(&sidecar) {
        if !meta.is_file() {
            return Err(StorageError::UnsafePath(format!(
                "rejected journal sidecar '{}' is not a regular file",
                sidecar.display()
            )));
        }
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&sidecar)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let linked = fs::symlink_metadata(&sidecar)?;
        let opened = file.metadata()?;
        if !opened.is_file() || linked.dev() != opened.dev() || linked.ino() != opened.ino() {
            return Err(StorageError::UnsafePath(format!(
                "rejected journal sidecar '{}' changed while it was opened",
                sidecar.display()
            )));
        }
        if opened.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    file.write_all(rejected)?;
    file.sync_all()?;
    Ok(())
}

/// A single recovery journal entry with sequence and checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    /// Monotonically increasing sequence number.
    pub seq: u64,
    /// Operation name or identifier.
    pub op: String,
    /// Operation payload bytes.
    pub payload: Vec<u8>,
    /// SHA-256 digest of payload.
    pub checksum: [u8; 32],
}

/// Append-only recovery journal with torn-tail self healing and durable fsync.
#[derive(Debug)]
pub struct RecoveryJournal {
    path: PathBuf,
    entries: Vec<JournalEntry>,
    next_seq: u64,
    append_blocked: Option<String>,
}

impl RecoveryJournal {
    /// Open or create a recovery journal at `path`.
    ///
    /// Verified entries are always returned as the readable prefix. A torn
    /// tail left by an interrupted append is dropped; when its bytes are
    /// preserved in the `.rejected` sidecar, the file is healed in place.
    /// If the sidecar cannot be written, the file is left unchanged and open
    /// still succeeds, but [`is_write_ready`](Self::is_write_ready) returns
    /// `false` and [`write_blocked_reason`](Self::write_blocked_reason) says
    /// why. Callers that append must check readiness first.
    ///
    /// Interior corruption causes an explicit `StorageError::Corruption`.
    pub fn open(path: &Path) -> Result<Self> {
        let mut entries = Vec::new();
        let mut append_blocked = None;
        if path.exists() {
            let data = read_file(path)?;
            let parse_result = parse_journal_with_healing(&data, &mut entries)?;
            if parse_result.repaired_bytes < data.len() {
                // A checksum cannot tell a torn append from later damage, so
                // the rejected bytes are kept beside the journal first. If they
                // cannot be kept, the journal is left as it is: the verified
                // entries stay readable, but appends are refused so that no new
                // record is written after an unrecovered tail.
                let rejected = &data[parse_result.repaired_bytes..];
                match write_rejected_sidecar(path, rejected) {
                    Ok(()) => {
                        // Self-heal: rewrite the verified prefix without the torn tail
                        let verified_data = &data[..parse_result.repaired_bytes];
                        atomic_write(path, verified_data)?;
                    }
                    Err(error) => {
                        append_blocked = Some(format!(
                            "rejected journal bytes could not be preserved: {error}"
                        ));
                    }
                }
            }
        }
        let next_seq = match entries.last() {
            Some(entry) => entry.seq.checked_add(1).ok_or_else(|| {
                StorageError::Corruption("journal sequence is exhausted at u64::MAX".into())
            })?,
            None => 1,
        };
        Ok(Self {
            path: path.to_path_buf(),
            entries,
            next_seq,
            append_blocked,
        })
    }

    /// Append an operation entry and durably sync it to disk.
    pub fn append(&mut self, op: impl Into<String>, payload: Vec<u8>) -> Result<JournalEntry> {
        if let Some(reason) = &self.append_blocked {
            return Err(StorageError::Corruption(format!(
                "journal append is blocked ({reason}); reopen before retrying"
            )));
        }
        let next_seq = self.next_seq.checked_add(1).ok_or_else(|| {
            StorageError::Corruption("journal sequence is exhausted at u64::MAX".into())
        })?;
        let checksum = sha256(&payload);
        let e = JournalEntry {
            seq: self.next_seq,
            op: op.into(),
            payload,
            checksum,
        };

        let mut encoded = Vec::new();
        encode_entry(&e, &mut encoded);

        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }

        if let Ok(meta) = fs::symlink_metadata(&self.path) {
            if !meta.is_file() && !meta.is_dir() {
                return Err(StorageError::UnsafePath(format!(
                    "journal '{}' is not a regular file",
                    self.path.display()
                )));
            }
        }

        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&self.path)?;
        file.seek(SeekFrom::End(0))?;

        let original_len = file.metadata()?.len();
        if let Err(error) = check_fail_point(FailPoint::JournalBeforeWrite) {
            return Err(self.rollback_append_error(&mut file, original_len, error));
        }
        if matches!(
            active_fail_point(),
            Some(
                FailPoint::JournalPartialWrite
                    | FailPoint::JournalPartialWriteRollbackTruncate
                    | FailPoint::JournalPartialWriteRollbackSync
            )
        ) {
            let partial_len = (encoded.len() / 2).max(1).min(encoded.len());
            if let Err(error) = file.write_all(&encoded[..partial_len]) {
                return Err(self.rollback_append_error(
                    &mut file,
                    original_len,
                    StorageError::from(error),
                ));
            }
            return Err(self.rollback_append_error(
                &mut file,
                original_len,
                StorageError::InjectedFailure("JournalPartialWrite"),
            ));
        }
        if let Err(error) = file.write_all(&encoded) {
            return Err(self.rollback_append_error(
                &mut file,
                original_len,
                StorageError::from(error),
            ));
        }
        if let Err(error) = file.flush() {
            return Err(self.rollback_append_error(
                &mut file,
                original_len,
                StorageError::from(error),
            ));
        }
        if let Err(error) = check_fail_point(FailPoint::JournalBeforeSync) {
            return Err(self.rollback_append_error(&mut file, original_len, error));
        }
        if let Err(error) = file.sync_all() {
            return Err(self.rollback_append_error(
                &mut file,
                original_len,
                StorageError::from(error),
            ));
        }

        self.entries.push(e.clone());
        self.next_seq = next_seq;
        Ok(e)
    }

    fn rollback_append_error(
        &mut self,
        file: &mut File,
        original_len: u64,
        append_error: StorageError,
    ) -> StorageError {
        match rollback_journal_append(file, original_len) {
            Ok(()) => append_error,
            Err(rollback_error) => {
                let reason = rollback_error.to_string();
                self.append_blocked = Some(reason.clone());
                StorageError::Io(format!(
                    "journal append failed ({append_error}); rollback failed ({reason}); reopen before retrying"
                ))
            }
        }
    }

    /// Whether [`append`](Self::append) can currently write. `false` when
    /// open could not preserve a torn tail, or when a failed append could not
    /// be rolled back. Reopen the journal, or clear it, to retry.
    pub fn is_write_ready(&self) -> bool {
        self.append_blocked.is_none()
    }

    /// The reason appends are refused, or `None` when the journal is write
    /// ready. The readable entries stay available either way.
    pub fn write_blocked_reason(&self) -> Option<&str> {
        self.append_blocked.as_deref()
    }

    /// Return all verified journal entries.
    pub fn entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether journal is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Durably clear the journal file and reset entries.
    pub fn clear(&mut self) -> Result<()> {
        atomic_write(&self.path, b"")?;
        self.entries.clear();
        self.next_seq = 1;
        self.append_blocked = None;
        Ok(())
    }

    /// Return the path of the journal file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Truncate and sync any bytes written by the failed append.
fn rollback_journal_append(file: &mut File, original_len: u64) -> Result<()> {
    if active_fail_point() == Some(FailPoint::JournalPartialWriteRollbackTruncate) {
        return Err(StorageError::InjectedFailure("JournalRollbackTruncate"));
    }
    file.set_len(original_len)?;
    if active_fail_point() == Some(FailPoint::JournalPartialWriteRollbackSync) {
        return Err(StorageError::InjectedFailure("JournalRollbackSync"));
    }
    file.sync_all()?;
    Ok(())
}

/// Magic of the legacy record, whose trailer is the SHA-256 of the payload only.
const MAGIC_V1: &[u8; 4] = b"LOOM";
/// Magic of the current record, whose trailer is the SHA-256 of every preceding
/// byte of the record, so sequence, operation and lengths are authenticated too.
const MAGIC_V2: &[u8; 4] = b"LOM2";

fn encode_entry(e: &JournalEntry, out: &mut Vec<u8>) {
    let start = out.len();
    out.extend_from_slice(MAGIC_V2);
    // Sequence number (u64 LE)
    out.extend_from_slice(&e.seq.to_le_bytes());
    // Op length (u32 LE) + op bytes
    out.extend_from_slice(&(e.op.len() as u32).to_le_bytes());
    out.extend_from_slice(e.op.as_bytes());
    // Payload length (u32 LE) + payload bytes
    out.extend_from_slice(&(e.payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&e.payload);
    // SHA-256 Checksum (32 bytes)
    let trailer = sha256(&out[start..]);
    out.extend_from_slice(&trailer);
}

struct JournalParseResult {
    repaired_bytes: usize,
}

fn parse_journal_with_healing(
    data: &[u8],
    out: &mut Vec<JournalEntry>,
) -> Result<JournalParseResult> {
    let mut pos = 0usize;
    let mut last_valid_pos = 0usize;
    let mut expected_seq = 1u64;

    while pos < data.len() {
        let entry_start = pos;

        // Check magic header
        if data.len() - pos < 4 {
            // Torn tail at magic header
            return Ok(JournalParseResult {
                repaired_bytes: last_valid_pos,
            });
        }
        let magic = &data[pos..pos + 4];
        let legacy = magic == MAGIC_V1;
        if !legacy && magic != MAGIC_V2 {
            // Interior corruption
            return Err(StorageError::Corruption(format!(
                "invalid journal entry magic at byte offset {pos}"
            )));
        }
        pos += 4;

        // Sequence number
        if data.len() - pos < 8 {
            return Ok(JournalParseResult {
                repaired_bytes: last_valid_pos,
            });
        }
        let seq = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
        pos += 8;

        if seq != expected_seq {
            return Err(StorageError::Corruption(format!(
                "non-sequential sequence number {seq} at offset {entry_start}, expected {expected_seq}"
            )));
        }

        // Op length and string
        if data.len() - pos < 4 {
            return Ok(JournalParseResult {
                repaired_bytes: last_valid_pos,
            });
        }
        let op_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;

        if data.len() - pos < op_len {
            return Ok(JournalParseResult {
                repaired_bytes: last_valid_pos,
            });
        }
        let op = match std::str::from_utf8(&data[pos..pos + op_len]) {
            Ok(s) => s.to_string(),
            Err(_) => {
                return Err(StorageError::Corruption(format!(
                    "non-UTF8 op name at offset {entry_start}"
                )));
            }
        };
        pos += op_len;

        // Payload length and data
        if data.len() - pos < 4 {
            return Ok(JournalParseResult {
                repaired_bytes: last_valid_pos,
            });
        }
        let payload_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;

        if data.len() - pos < payload_len {
            return Ok(JournalParseResult {
                repaired_bytes: last_valid_pos,
            });
        }
        let payload = data[pos..pos + payload_len].to_vec();
        pos += payload_len;

        // Checksum
        if data.len() - pos < 32 {
            return Ok(JournalParseResult {
                repaired_bytes: last_valid_pos,
            });
        }
        let trailer: [u8; 32] = data[pos..pos + 32].try_into().unwrap();
        let expected = if legacy {
            sha256(&payload)
        } else {
            sha256(&data[entry_start..pos])
        };
        pos += 32;

        if trailer != expected {
            // A bad trailer on the very last record is a torn append: heal it.
            if pos == data.len() {
                break;
            }
            return Err(StorageError::Corruption(format!(
                "checksum mismatch for entry sequence {seq} at offset {entry_start}"
            )));
        }

        out.push(JournalEntry {
            seq,
            op,
            checksum: sha256(&payload),
            payload,
        });

        expected_seq += 1;
        last_valid_pos = pos;
    }

    Ok(JournalParseResult {
        repaired_bytes: last_valid_pos,
    })
}

/// A managed autosave slot.
#[derive(Debug, Clone)]
pub struct AutosaveSlot {
    /// Full path to the autosave file.
    pub path: PathBuf,
    /// SHA-256 of the last written content.
    pub sha: [u8; 32],
}

/// Manages periodic autosaves for documents.
#[derive(Debug)]
pub struct Autosave {
    dir: PathBuf,
    last: Option<AutosaveSlot>,
}

impl Autosave {
    /// Create an autosave manager rooted in `dir`.
    pub fn in_dir(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            last: None,
        })
    }

    /// Save a snapshot atomically.
    pub fn save_snapshot(&mut self, name: &str, data: &[u8]) -> Result<AutosaveSlot> {
        let count = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let path = self
            .dir
            .join(format!("{name}-{timestamp}-{count}.autosave"));
        atomic_write(&path, data)?;
        let slot = AutosaveSlot {
            path,
            sha: sha256(data),
        };
        self.last = Some(slot.clone());
        Ok(slot)
    }

    /// Return the most recent autosave slot.
    pub fn last(&self) -> Option<&AutosaveSlot> {
        self.last.as_ref()
    }

    /// Verify that the last autosave file exists and its checksum matches.
    pub fn verify_last(&self) -> bool {
        if let Some(slot) = &self.last {
            match read_file(&slot.path) {
                Ok(data) => sha256(&data) == slot.sha,
                Err(_) => false,
            }
        } else {
            false
        }
    }

    /// Prune older autosaves based on actual file modification time, keeping `keep` newest files.
    pub fn prune_keep(&mut self, keep: usize) -> Result<()> {
        let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
        if self.dir.exists() {
            for entry in fs::read_dir(&self.dir)? {
                let entry = entry?;
                let path = entry.path();
                if path
                    .extension()
                    .map(|ext| ext == "autosave")
                    .unwrap_or(false)
                {
                    let mtime = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(UNIX_EPOCH);
                    files.push((mtime, path));
                }
            }
        }

        // Sort by actual modification time (newest first)
        files.sort_by_key(|a| std::cmp::Reverse(a.0));

        if files.len() > keep {
            for (_, path) in &files[keep..] {
                let _ = fs::remove_file(path);
            }
        }

        Ok(())
    }
}

/// Compute SHA-256 hash of a file.
pub fn file_sha256(path: &Path) -> Result<[u8; 32]> {
    let data = read_file(path)?;
    Ok(sha256(&data))
}

#[cfg(test)]
mod tests;
