//! `loom-storage` provides crash-resilient, transactional local storage primitives:
//! atomic file writes via unique temporary files, directory syncing, timestamp-aware
//! autosave management, failure injection, and append-only recovery journaling with
//! torn-tail self-healing and interior corruption detection.

#![deny(unsafe_code)]
#![warn(missing_docs)]

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_replace;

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
        }));
    }
    Ok(())
}

fn active_fail_point() -> Option<FailPoint> {
    FAIL_POINT.with(|cell| cell.get())
}

/// Writes `data` through a same-directory temporary file, then replaces `path` after syncing the file.
///
/// On Windows, an existing destination is replaced through the recoverable replacement path.
///
/// # Errors
/// Returns an error if creating the parent or temporary file, writing or syncing the data, or replacing the destination fails.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| StorageError::UnsafePath(path.display().to_string()))?;
    fs::create_dir_all(parent)?;

    if path.exists() {
        let meta = fs::metadata(path)?;
        if meta.permissions().readonly() {
            return Err(StorageError::Io(format!(
                "destination '{}' is read-only",
                path.display()
            )));
        }
    }

    check_fail_point(FailPoint::BeforeTempCreate)?;

    // The destination must name a file, but the staging name stays short
    // and independent of it: a 240-byte destination basename would push a
    // derived staging name past the 255-byte component limit.
    path.file_name()
        .ok_or_else(|| StorageError::UnsafePath(path.display().to_string()))?;

    let count = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_name = format!(".loom-tmp-{pid}-{count}-{now}");
    let tmp_path = parent.join(tmp_name);

    // Write and sync the temporary file first. On any failure (including a
    // full volume mid-write) remove the temporary sibling so no orphan is
    // left behind; the destination has not been touched yet.
    let write_outcome = (|| -> Result<()> {
        let mut file = File::create(&tmp_path)?;
        check_fail_point(FailPoint::DuringWrite)?;
        file.write_all(data)?;
        file.flush()?;
        check_fail_point(FailPoint::BeforeSync)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_outcome {
        let _ = fs::remove_file(&tmp_path);
        return Err(error);
    }

    if let Err(error) = check_fail_point(FailPoint::BeforeRename) {
        let _ = fs::remove_file(&tmp_path);
        return Err(error);
    }

    #[cfg(windows)]
    if path.exists() {
        // ReplaceFileW keeps the existing target recoverable until replacement
        // succeeds. Its backup path is in the same directory and volume.
        // Replacement/restore failures retain the recovery files for manual
        // recovery; a backup-preparation failure removes the stage inside
        // `replace_existing` before any replacement was attempted.
        windows_replace::replace_existing(path, &tmp_path)?;
    } else {
        // A newly created target has nothing to preserve. Rename fails rather
        // than overwriting if another process creates it after the exists check.
        if let Err(error) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(error.into());
        }
    }

    #[cfg(not(windows))]
    if let Err(error) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(error.into());
    }

    // Durably sync directory on Unix
    #[cfg(unix)]
    {
        let _ = File::open(parent).and_then(|d| d.sync_all());
    }

    Ok(())
}

/// Read a file completely into memory.
pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(buf)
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
    /// Automatically detects and heals torn-tail appends caused by prior process termination.
    /// Interior corruption causes an explicit `StorageError::Corruption`.
    pub fn open(path: &Path) -> Result<Self> {
        let mut entries = Vec::new();
        if path.exists() {
            let data = read_file(path)?;
            let parse_result = parse_journal_with_healing(&data, &mut entries)?;
            if parse_result.repaired_bytes < data.len() {
                // Self-heal: rewrite the verified prefix without the torn tail
                let verified_data = &data[..parse_result.repaired_bytes];
                atomic_write(path, verified_data)?;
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
            append_blocked: None,
        })
    }

    /// Append an operation entry and durably sync it to disk.
    pub fn append(&mut self, op: impl Into<String>, payload: Vec<u8>) -> Result<JournalEntry> {
        if let Some(reason) = &self.append_blocked {
            return Err(StorageError::Corruption(format!(
                "journal append is blocked after rollback failed ({reason}); reopen before retrying"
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

fn encode_entry(e: &JournalEntry, out: &mut Vec<u8>) {
    // Magic header (4 bytes: 'L', 'O', 'O', 'M')
    out.extend_from_slice(b"LOOM");
    // Sequence number (u64 LE)
    out.extend_from_slice(&e.seq.to_le_bytes());
    // Op length (u32 LE) + op bytes
    out.extend_from_slice(&(e.op.len() as u32).to_le_bytes());
    out.extend_from_slice(e.op.as_bytes());
    // Payload length (u32 LE) + payload bytes
    out.extend_from_slice(&(e.payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&e.payload);
    // SHA-256 Checksum (32 bytes)
    out.extend_from_slice(&e.checksum);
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
        if &data[pos..pos + 4] != b"LOOM" {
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
        let checksum: [u8; 32] = data[pos..pos + 32].try_into().unwrap();
        pos += 32;

        let expected_checksum = sha256(&payload);
        if checksum != expected_checksum {
            return Err(StorageError::Corruption(format!(
                "checksum mismatch for entry sequence {seq} at offset {entry_start}"
            )));
        }

        out.push(JournalEntry {
            seq,
            op,
            payload,
            checksum,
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
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("loom-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn atomic_write_roundtrip_and_no_tmp_leak() {
        let dir = temp_dir("atomic");
        let p = dir.join("doc.loomdoc");
        atomic_write(&p, b"hello").unwrap();
        assert_eq!(read_file(&p).unwrap(), b"hello");
        atomic_write(&p, b"world").unwrap();
        assert_eq!(read_file(&p).unwrap(), b"world");

        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("tmp"))
            .collect();
        assert!(left.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_accepts_a_near_limit_destination_name() {
        // 236 letters + ".pdf" is a legal 240-byte component; a staging
        // name derived from it would exceed the 255-byte limit.
        let dir = temp_dir("long-name");
        let p = dir.join(format!("{}.pdf", "a".repeat(236)));
        atomic_write(&p, b"payload").unwrap();
        assert_eq!(read_file(&p).unwrap(), b"payload");
        atomic_write(&p, b"again").unwrap();
        assert_eq!(read_file(&p).unwrap(), b"again");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prior_valid_destination_survives_interrupted_write() {
        let dir = temp_dir("failpoint");
        let path = dir.join("important.loomdoc");
        atomic_write(&path, b"original-good-data").unwrap();

        for fp in [
            FailPoint::BeforeTempCreate,
            FailPoint::DuringWrite,
            FailPoint::BeforeSync,
            FailPoint::BeforeRename,
        ] {
            set_fail_point(Some(fp));
            let res = atomic_write(&path, b"corrupted-overwrite");
            assert!(res.is_err(), "failpoint {:?} should cause error", fp);
            // Prior valid file must be completely intact
            assert_eq!(read_file(&path).unwrap(), b"original-good-data");
        }

        set_fail_point(None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_write_removes_tmp_and_preserves_destination() {
        let dir = temp_dir("tmp-cleanup");
        let path = dir.join("important.loomdoc");
        atomic_write(&path, b"original-good-data").unwrap();

        for fp in [
            FailPoint::BeforeTempCreate,
            FailPoint::DuringWrite,
            FailPoint::BeforeSync,
            FailPoint::BeforeRename,
        ] {
            set_fail_point(Some(fp));
            let res = atomic_write(&path, b"corrupted-overwrite");
            set_fail_point(None);
            assert!(res.is_err(), "failpoint {:?} should cause error", fp);
            // Prior valid file must be completely intact.
            assert_eq!(read_file(&path).unwrap(), b"original-good-data");
            // The interrupted attempt must not leave its temporary sibling.
            let leftovers: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().contains("loom-tmp"))
                .collect();
            assert!(
                leftovers.is_empty(),
                "failpoint {:?} left temp files behind: {:?}",
                fp,
                leftovers.iter().map(|e| e.file_name()).collect::<Vec<_>>()
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_append_reopen_and_checksum() {
        let dir = temp_dir("journal");
        let p = dir.join("recovery.journal");
        {
            let mut j = RecoveryJournal::open(&p).unwrap();
            j.append("edit.bold", vec![1, 2, 3]).unwrap();
            j.append("edit.italic", vec![4]).unwrap();
        }
        let j2 = RecoveryJournal::open(&p).unwrap();
        assert_eq!(j2.len(), 2);
        assert_eq!(j2.entries()[0].op, "edit.bold");
        assert_eq!(j2.entries()[0].payload, vec![1, 2, 3]);
        assert_eq!(j2.entries()[1].seq, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_journal_write_does_not_consume_sequence() {
        let dir = temp_dir("journal-failed-write");
        let p = dir.join("recovery.journal");
        let mut journal = RecoveryJournal::open(&p).unwrap();

        set_fail_point(Some(FailPoint::JournalBeforeWrite));
        assert!(journal.append("edit", vec![1, 2, 3]).is_err());
        set_fail_point(None);

        let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
        assert_eq!(entry.seq, 1);
        let reopened = RecoveryJournal::open(&p).unwrap();
        assert_eq!(reopened.entries()[0].seq, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_journal_open_does_not_consume_sequence() {
        let dir = temp_dir("journal-failed-open");
        let p = dir.join("recovery.journal");
        let mut journal = RecoveryJournal::open(&p).unwrap();
        fs::create_dir(&p).unwrap();

        let error = journal.append("edit", vec![1, 2, 3]).unwrap_err();
        assert!(matches!(error, StorageError::Io(_)));
        fs::remove_dir(&p).unwrap();

        let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
        assert_eq!(entry.seq, 1);
        let reopened = RecoveryJournal::open(&p).unwrap();
        assert_eq!(reopened.entries()[0].seq, 1);
        assert_eq!(reopened.entries()[0].payload, vec![4, 5, 6]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_journal_write_is_truncated_before_retry() {
        let dir = temp_dir("journal-partial-write");
        let p = dir.join("recovery.journal");
        let mut journal = RecoveryJournal::open(&p).unwrap();

        set_fail_point(Some(FailPoint::JournalPartialWrite));
        let error = journal.append("edit", vec![1, 2, 3]).unwrap_err();
        assert_eq!(error, StorageError::InjectedFailure("JournalPartialWrite"));
        set_fail_point(None);

        let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
        assert_eq!(entry.seq, 1);
        let reopened = RecoveryJournal::open(&p).unwrap();
        assert_eq!(reopened.entries()[0].payload, vec![4, 5, 6]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_journal_sync_is_truncated_before_retry() {
        let dir = temp_dir("journal-failed-sync");
        let p = dir.join("recovery.journal");
        let mut journal = RecoveryJournal::open(&p).unwrap();

        set_fail_point(Some(FailPoint::JournalBeforeSync));
        let error = journal.append("edit", vec![1, 2, 3]).unwrap_err();
        assert_eq!(error, StorageError::InjectedFailure("JournalBeforeSync"));
        set_fail_point(None);

        let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
        assert_eq!(entry.seq, 1);
        let reopened = RecoveryJournal::open(&p).unwrap();
        assert_eq!(reopened.entries()[0].payload, vec![4, 5, 6]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_failures_block_the_handle_and_reopen_recovers_next_sequence() {
        for (fail_point, suffix, rollback_error) in [
            (
                FailPoint::JournalPartialWriteRollbackTruncate,
                "truncate",
                "injected failure at: JournalRollbackTruncate",
            ),
            (
                FailPoint::JournalPartialWriteRollbackSync,
                "sync",
                "injected failure at: JournalRollbackSync",
            ),
        ] {
            let dir = temp_dir(&format!("journal-rollback-{suffix}"));
            let p = dir.join("recovery.journal");
            let mut journal = RecoveryJournal::open(&p).unwrap();
            assert_eq!(journal.append("seed", vec![1]).unwrap().seq, 1);

            set_fail_point(Some(fail_point));
            let append_error = journal.append("failed", vec![2, 3, 4]).unwrap_err();
            set_fail_point(None);
            assert!(matches!(&append_error, StorageError::Io(_)));
            let diagnostic = append_error.to_string();
            assert!(
                diagnostic.contains("injected failure at: JournalPartialWrite"),
                "{diagnostic}"
            );
            assert!(diagnostic.contains(rollback_error), "{diagnostic}");

            let failed_tail_len = fs::metadata(&p).unwrap().len();
            let blocked_error = journal.append("same-handle-retry", vec![5]).unwrap_err();
            assert!(matches!(blocked_error, StorageError::Corruption(_)));
            assert_eq!(fs::metadata(&p).unwrap().len(), failed_tail_len);
            drop(journal);

            let mut reopened = RecoveryJournal::open(&p).unwrap();
            assert_eq!(reopened.len(), 1);
            assert_eq!(reopened.entries()[0].seq, 1);
            assert_eq!(reopened.entries()[0].op, "seed");
            assert_eq!(reopened.append("recovered", vec![6]).unwrap().seq, 2);

            let final_reopen = RecoveryJournal::open(&p).unwrap();
            assert_eq!(final_reopen.len(), 2);
            assert_eq!(final_reopen.entries()[1].seq, 2);
            assert_eq!(final_reopen.entries()[1].op, "recovered");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn journal_torn_tail_self_heals() {
        let dir = temp_dir("torn-tail");
        let p = dir.join("recovery.journal");
        {
            let mut j = RecoveryJournal::open(&p).unwrap();
            j.append("op.1", vec![10, 20]).unwrap();
            j.append("op.2", vec![30, 40]).unwrap();
        }

        // Simulate crash during append: append half a record to the end of the file
        let mut file = OpenOptions::new().append(true).open(&p).unwrap();
        file.write_all(b"LOOM\x03\x00\x00\x00\x00\x00\x00\x00partial")
            .unwrap();
        drop(file);

        // Open should heal torn tail, keeping the two verified records
        let mut j2 = RecoveryJournal::open(&p).unwrap();
        assert_eq!(j2.len(), 2);
        assert_eq!(j2.entries()[0].op, "op.1");
        assert_eq!(j2.entries()[1].op, "op.2");

        // Appending a new record works cleanly with next sequence number 3
        j2.append("op.3", vec![50]).unwrap();
        assert_eq!(j2.entries()[2].seq, 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_interior_corruption_fails_loudly() {
        let dir = temp_dir("corrupt-interior");
        let p = dir.join("recovery.journal");
        {
            let mut j = RecoveryJournal::open(&p).unwrap();
            j.append("op.1", vec![10, 20]).unwrap();
            j.append("op.2", vec![30, 40]).unwrap();
            j.append("op.3", vec![50, 60]).unwrap();
        }

        // Corrupt a byte in the interior record payload
        let mut data = fs::read(&p).unwrap();
        data[25] ^= 0xff; // Flip bits in interior record
        fs::write(&p, data).unwrap();

        let result = RecoveryJournal::open(&p);
        assert!(matches!(result, Err(StorageError::Corruption(_))));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_clear() {
        let dir = temp_dir("journal-clear");
        let p = dir.join("recovery.journal");
        let mut j = RecoveryJournal::open(&p).unwrap();
        j.append("a", vec![]).unwrap();
        assert_eq!(j.len(), 1);
        j.clear().unwrap();
        assert!(j.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn autosave_recency_pruning() {
        let dir = temp_dir("autosave-prune");
        let mut a = Autosave::in_dir(&dir).unwrap();
        for i in 0..5 {
            a.save_snapshot(&format!("doc-{i}"), &[i]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        a.prune_keep(2).unwrap();
        let remaining = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.path()
                    .extension()
                    .map(|s| s == "autosave")
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(remaining, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_path_validation() {
        assert!(is_safe_storage_path(Path::new("doc/contents.x")));
        assert!(!is_safe_storage_path(Path::new("../secret.x")));
        assert!(is_absolute_path(Path::new("/etc/passwd")));
        assert!(!is_absolute_path(Path::new("relative")));
    }
}
