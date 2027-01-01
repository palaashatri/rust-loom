//! Plaintext copies of unsaved edits that a refused Set Password keeps beside
//! the recovery store. Each attempt writes its own copy under a unique name, so
//! a later attempt never overwrites or removes another attempt's copy. A copy is
//! owner-only on unix, and it is either complete or absent under its name.
//!
//! A copy's file holds one header line, the JSON of the file it saves to (or
//! `null`), then the workbook package. Startup offers the oldest copy.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Between the store's name and a copy's unique suffix.
const MARKER: &str = ".protection-copy-";
/// The suffix of a copy that is still being written. Never a complete copy.
const PARTIAL: &str = ".partial";

static NEXT: AtomicU64 = AtomicU64::new(0);

fn base_name(legacy_directory: &Path) -> String {
    legacy_directory.file_name().map_or_else(
        || "sheets-recovery".into(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// A new, unused path for a copy. The time is zero-padded, so names sort
/// oldest first, and the process id and a counter keep concurrent attempts apart.
fn new_path(legacy_directory: &Path) -> PathBuf {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let counter = NEXT.fetch_add(1, Ordering::SeqCst);
    legacy_directory.with_file_name(format!(
        "{}{MARKER}{millis:020}-{:010}-{counter:010}",
        base_name(legacy_directory),
        std::process::id(),
    ))
}

fn partial_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(PARTIAL);
    path.with_file_name(name)
}

/// Creates `path` exclusively, owner-only on unix, and writes `bytes` to it.
fn create_exclusive(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Writes a new copy of `package` for `source`, exclusively under a unique
/// name, and returns its path. The copy appears under that name only once it
/// is complete: it is written as a partial file and linked into place, which
/// fails rather than replacing any file already there.
pub(crate) fn write_new(
    legacy_directory: &Path,
    source: Option<&Path>,
    package: &[u8],
) -> Result<PathBuf, String> {
    let path = new_path(legacy_directory);
    let partial = partial_of(&path);
    let bytes = encode(source, package)?;
    let written = create_exclusive(&partial, &bytes)
        .and_then(|()| fs::hard_link(&partial, &path))
        .map(|()| {
            // The copy is complete now. A stray partial name is not a copy, so
            // failing to remove it does not refuse the copy.
            let _ = fs::remove_file(&partial);
            sync_parent(&path);
        });
    match written {
        Ok(()) => Ok(path),
        Err(error) => {
            let _ = fs::remove_file(&partial);
            Err(format!("write {}: {error}", path.display()))
        }
    }
}

fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
    }
}

fn encode(source: Option<&Path>, package: &[u8]) -> Result<Vec<u8>, String> {
    let source = source.map(|path| path.to_string_lossy().into_owned());
    let mut bytes = serde_json::to_vec(&source).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    bytes.extend_from_slice(package);
    Ok(bytes)
}

/// The complete copies beside the store, oldest first. Partial files are left
/// out: they were never complete.
pub(crate) fn discover(legacy_directory: &Path) -> Result<Vec<PathBuf>, String> {
    let Some(parent) = legacy_directory.parent() else {
        return Ok(Vec::new());
    };
    let prefix = format!("{}{MARKER}", base_name(legacy_directory));
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("read {}: {error}", parent.display())),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", parent.display()))?;
        let path = entry.path();
        let matches = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(&prefix) && !name.ends_with(PARTIAL));
        if matches {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// The file a copy saves to (`None` when untitled) and its workbook package.
pub(crate) fn read(path: &Path) -> Result<(Option<PathBuf>, Vec<u8>), String> {
    let bytes = fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let split = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or_else(|| format!("{} has no header", path.display()))?;
    let source: Option<String> = serde_json::from_slice(&bytes[..split])
        .map_err(|error| format!("{} has an unreadable header: {error}", path.display()))?;
    Ok((source.map(PathBuf::from), bytes[split + 1..].to_vec()))
}

/// Removes a copy. One that is already gone counts as removed.
pub(crate) fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("remove {}: {error}", path.display())),
    }
}
