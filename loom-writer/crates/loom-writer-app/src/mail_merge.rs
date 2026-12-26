//! "Mail Merge": pick a CSV, pick a file name, and get one Word document per
//! record beside it. The merge itself lives in `loom_writer_core`.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use loom_command::{CommandInvocation, InvocationSource};
use loom_desktop::{FileFilter, OpenFileRequest, SaveFileRequest};
use loom_writer_core::{export_docx, merge_records, WriterDocument};
use slint::ComponentHandle;

use super::{docx_export, initial_directory, GuiState, WriterApp};

pub(crate) const COMMAND_ID: &str = "file.mail_merge";

/// What a merge wrote, and the staging entries it could not remove. Staging holds
/// plaintext copies of the merged documents, so those are reported by name.
struct Merged {
    written: Vec<PathBuf>,
    leftovers: Vec<String>,
}

/// Writes `name-1.docx`, `name-2.docx`, … next to `base`. Existing files are
/// never replaced: the dialog only confirmed `base` itself. Each export is staged
/// on disk as soon as it is made, so only one serialized document is in memory.
fn merge_to_files(doc: &WriterDocument, csv: &Path, base: &Path) -> Result<Merged, String> {
    let data =
        std::fs::read_to_string(csv).map_err(|error| format!("read {}: {error}", csv.display()))?;
    let merged = merge_records(doc, &data)?;
    let stem = base
        .file_stem()
        .ok_or("choose a file name")?
        .to_string_lossy()
        .into_owned();
    let targets: Vec<PathBuf> = (1..=merged.len())
        .map(|number| base.with_file_name(format!("{stem}-{number}.docx")))
        .collect();
    if let Some(taken) = targets.iter().find(|path| path.exists()) {
        return Err(format!("{} already exists", taken.display()));
    }
    let parent = base
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut leftovers = reclaim_stale_staging(parent);
    let mut staging = Staging::create(parent).map_err(|error| with_leftovers(error, &leftovers))?;
    let outcome = stage_and_commit(&mut staging, &merged, &targets);
    leftovers.extend(staging.finish());
    match outcome {
        Ok(written) => Ok(Merged { written, leftovers }),
        Err(error) => Err(with_leftovers(error, &leftovers)),
    }
}

/// Adds the staging files that could not be removed to an error message.
fn with_leftovers(error: String, leftovers: &[String]) -> String {
    if leftovers.is_empty() {
        error
    } else {
        format!(
            "{error}; could not remove staging files that hold merged copies: {}",
            leftovers.join(", ")
        )
    }
}

/// Stages every export, and only then publishes them. A failed export publishes
/// nothing.
fn stage_and_commit(
    staging: &mut Staging,
    merged: &[WriterDocument],
    targets: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let mut pairs = Vec::with_capacity(merged.len());
    for (index, (document, target)) in merged.iter().zip(targets).enumerate() {
        let export = export_docx(document).map_err(|error| error.to_string())?;
        let staged = staging.stage(index, &export.bytes)?;
        pairs.push((staged, target.clone()));
    }
    commit_all(&pairs)
}

/// Name prefix of a staging folder. Only this program creates folders with it.
const STAGING_PREFIX: &str = ".loom-merge-";
/// The lock file in each staging folder. A merge holds an exclusive lock on it
/// while it uses the folder, so a folder whose lock can be taken is stale.
const STAGING_LOCK: &str = "lock";
/// The contents of a lock file: what marks its folder as this program's.
const STAGING_MARK: &[u8] = b"loom-writer mail-merge staging/1\n";

/// A private directory, created beside the outputs, that holds each serialized
/// document until every export has succeeded. The directory and its files are
/// created exclusively, and the directory is owner-only where the platform allows,
/// so nothing already in the folder is followed or reused. The lock file is taken
/// before anything is staged; a merge that stops leaves its folder unlocked, and
/// the next merge reclaims it.
struct Staging {
    dir: PathBuf,
    files: Vec<PathBuf>,
    lock: File,
}

impl Staging {
    fn create(parent: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let process = std::process::id();
        for _ in 0..1000 {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!("{STAGING_PREFIX}{process}-{sequence}"));
            match create_private_dir(&dir) {
                Ok(()) => return Self::claim(dir),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(format!("create {}: {error}", dir.display())),
            }
        }
        Err("could not create a staging folder for the merge".into())
    }

    /// Creates the lock file of a new folder, locks it, and only then writes the
    /// mark. A reclaiming merge takes the lock of a folder only once it sees the
    /// mark, so it never takes the lock of a folder that is being claimed.
    fn claim(dir: PathBuf) -> Result<Self, String> {
        let lock_path = dir.join(STAGING_LOCK);
        let claimed = (|| {
            let mut lock = create_private_file(&lock_path)
                .map_err(|error| format!("create {}: {error}", lock_path.display()))?;
            lock.try_lock()
                .map_err(|error| format!("lock {}: {error}", lock_path.display()))?;
            lock.write_all(STAGING_MARK)
                .and_then(|()| lock.sync_all())
                .map_err(|error| format!("write {}: {error}", lock_path.display()))?;
            Ok(lock)
        })();
        match claimed {
            Ok(lock) => Ok(Self {
                dir,
                files: Vec::new(),
                lock,
            }),
            Err(error) => {
                // The folder was created exclusively for this merge and holds
                // nothing but the lock file, which is removed with it.
                let _ = std::fs::remove_dir_all(&dir);
                Err(error)
            }
        }
    }

    /// Writes `bytes` to a new file named for its position, and returns its path.
    /// The name is short and independent of the output name, so it always fits.
    fn stage(&mut self, index: usize, bytes: &[u8]) -> Result<PathBuf, String> {
        let path = self.dir.join(format!("{index}.tmp"));
        let mut file = create_private_file(&path)
            .map_err(|error| format!("write {}: {error}", path.display()))?;
        // Recorded as soon as the file exists, so a partial write is removed too.
        self.files.push(path.clone());
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("write {}: {error}", path.display()))?;
        Ok(path)
    }

    /// Removes the staged files and their folder. Returns each entry that could
    /// not be removed; an empty list means nothing was left behind.
    fn finish(self) -> Vec<String> {
        let Self { dir, files, lock } = self;
        let mut leftovers = Vec::new();
        for file in &files {
            if let Err(error) = std::fs::remove_file(file) {
                if file.exists() {
                    leftovers.push(format!("{} ({error})", file.display()));
                }
            }
        }
        // The lock is released before the lock file is removed, which Windows
        // requires for a file that is open.
        drop(lock);
        if leftovers.is_empty() {
            leftovers.extend(remove_lock_and_folder(&dir));
        }
        leftovers
    }
}

/// Removes the lock file and then the folder, which holds nothing else. Returns
/// what could not be removed.
fn remove_lock_and_folder(dir: &Path) -> Vec<String> {
    let lock = dir.join(STAGING_LOCK);
    if let Err(error) = std::fs::remove_file(&lock) {
        return vec![format!("{} ({error})", lock.display())];
    }
    if let Err(error) = std::fs::remove_dir(dir) {
        return vec![format!("{} ({error})", dir.display())];
    }
    Vec::new()
}

/// Reclaims the staging folders that interrupted merges left in `parent`. A folder
/// qualifies only when its name, its lock file's mark and its contents are all
/// this program's, and no merge holds its lock. Anything else is left alone.
/// Returns the entries that could not be removed.
fn reclaim_stale_staging(parent: &Path) -> Vec<String> {
    let Ok(listing) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut leftovers = Vec::new();
    for entry in listing.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let dir = entry.path();
        let is_folder = std::fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir());
        if is_staging_folder_name(name) && is_folder {
            leftovers.extend(reclaim_folder(&dir));
        }
    }
    leftovers
}

/// Removes one staging folder if it is stale and holds only staged documents.
fn reclaim_folder(dir: &Path) -> Vec<String> {
    let lock_path = dir.join(STAGING_LOCK);
    let Ok(mut lock) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
    else {
        return Vec::new();
    };
    // Only a lock file that carries the mark is this program's. A merge that
    // is still claiming the folder has not written the mark, so it is skipped.
    let mut mark = Vec::new();
    if lock.read_to_end(&mut mark).is_err() || mark != STAGING_MARK {
        return Vec::new();
    }
    // A held lock belongs to a merge that is running right now.
    if lock.try_lock().is_err() {
        return Vec::new();
    }
    let Ok(listing) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut staged = Vec::new();
    for entry in listing {
        let Ok(entry) = entry else {
            return Vec::new();
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == STAGING_LOCK {
            continue;
        }
        if !is_staged_file_name(&name) {
            return Vec::new();
        }
        staged.push(entry.path());
    }
    let mut leftovers = Vec::new();
    for file in &staged {
        if let Err(error) = std::fs::remove_file(file) {
            if file.exists() {
                leftovers.push(format!("{} ({error})", file.display()));
            }
        }
    }
    if !leftovers.is_empty() {
        return leftovers;
    }
    drop(lock);
    remove_lock_and_folder(dir)
}

/// Whether `name` is a staging folder name this program creates.
fn is_staging_folder_name(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX)
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(process, sequence)| is_digits(process) && is_digits(sequence))
}

/// Whether `name` is a staged document file this program writes: `<index>.tmp`.
fn is_staged_file_name(name: &str) -> bool {
    name.strip_suffix(".tmp").is_some_and(is_digits)
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dir)
}

/// Creates `path` only if nothing is there. Symbolic links are not followed: an
/// existing entry of any kind makes the creation fail.
fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// The identity of a file on disk, where the platform reports one. Rollback only
/// removes a file that is still the one this merge created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

#[cfg(unix)]
fn identity_of(metadata: &std::fs::Metadata) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    Some(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

/// Without a platform identity (Windows), rollback compares contents instead.
#[cfg(not(unix))]
fn identity_of(_metadata: &std::fs::Metadata) -> Option<FileIdentity> {
    None
}

/// An output this merge created, with the identity of the file it created.
struct CreatedFile {
    path: PathBuf,
    identity: Option<FileIdentity>,
    /// The staged document it was published from.
    staged: PathBuf,
    /// Whether all of the staged document reached it.
    complete: bool,
}

impl CreatedFile {
    /// Whether the entry now at `path` is still what this merge created.
    fn is_still_ours(&self, metadata: &std::fs::Metadata) -> bool {
        if self.identity.is_some() {
            return identity_of(metadata) == self.identity;
        }
        if !metadata.is_file() {
            return false;
        }
        match (std::fs::read(&self.path), std::fs::read(&self.staged)) {
            (Ok(now), Ok(staged)) if self.complete => now == staged,
            // A copy that failed part way left a beginning of the document.
            (Ok(now), Ok(staged)) => staged.starts_with(&now),
            _ => false,
        }
    }
}

/// Publishes each staged document at its target name, or none of them. A failure
/// removes the outputs this call created, and nothing else.
fn commit_all(pairs: &[(PathBuf, PathBuf)]) -> Result<Vec<PathBuf>, String> {
    let mut created = Vec::with_capacity(pairs.len());
    for (staged, target) in pairs {
        if let Err(error) = publish(staged, target, &mut created, hard_link_at) {
            return Err(rollback(&created, &error));
        }
    }
    Ok(created.into_iter().map(|file| file.path).collect())
}

/// `std::fs::hard_link` with concrete parameter types, so it can be passed as the
/// link function of `publish`.
fn hard_link_at(staged: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::hard_link(staged, target)
}

/// Publishes `staged` at `target`, which must not exist. A hard link fails when the
/// name is taken, so a file created since the check is never replaced. Where hard
/// links are unsupported (FAT and exFAT, for example) the target is created
/// exclusively and filled from the staged file instead.
fn publish(
    staged: &Path,
    target: &Path,
    created: &mut Vec<CreatedFile>,
    link: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    match link(staged, target) {
        Ok(()) => {
            // The staged file and the target are one inode now, so its identity is
            // the identity of what was published.
            let identity = std::fs::metadata(staged)
                .ok()
                .and_then(|metadata| identity_of(&metadata));
            created.push(CreatedFile {
                path: target.to_path_buf(),
                identity,
                staged: staged.to_path_buf(),
                complete: true,
            });
            // The inode is the owner-only staged file, so the output takes the mode
            // of an ordinary new file here. A failure rolls this output back.
            set_ordinary_mode(staged, target)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(format!("{} already exists", target.display()))
        }
        Err(_) => copy_new(staged, target, created),
    }
}

/// Gives a published hard link the mode of an ordinary new file. The mode is read
/// from a file created with default options in the staging folder, so the umask
/// applies exactly as it does to every other new file.
#[cfg(unix)]
fn set_ordinary_mode(staged: &Path, target: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let folder = staged.parent().unwrap_or(Path::new("."));
    let probe = folder.join("mode-probe");
    let probed = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|file| file.metadata())
        .map(|metadata| metadata.permissions().mode() & 0o777);
    let removed = std::fs::remove_file(&probe);
    let mode = probed.map_err(|error| format!("write {}: {error}", probe.display()))?;
    removed.map_err(|error| format!("write {}: {error}", probe.display()))?;
    std::fs::set_permissions(target, std::fs::Permissions::from_mode(mode))
        .map_err(|error| format!("write {}: {error}", target.display()))
}

#[cfg(not(unix))]
fn set_ordinary_mode(_staged: &Path, _target: &Path) -> Result<(), String> {
    Ok(())
}

/// Creates `target` exclusively and copies `staged` into it. The target is recorded
/// before any byte is copied, so a failed copy removes the partial file.
fn copy_new(staged: &Path, target: &Path, created: &mut Vec<CreatedFile>) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => format!("{} already exists", target.display()),
            _ => format!("write {}: {error}", target.display()),
        })?;
    created.push(CreatedFile {
        path: target.to_path_buf(),
        identity: file
            .metadata()
            .ok()
            .and_then(|metadata| identity_of(&metadata)),
        staged: staged.to_path_buf(),
        complete: false,
    });
    let mut source =
        File::open(staged).map_err(|error| format!("read {}: {error}", staged.display()))?;
    std::io::copy(&mut source, &mut file)
        .and_then(|_| file.sync_all())
        .map_err(|error| format!("write {}: {error}", target.display()))?;
    if let Some(published) = created.last_mut() {
        published.complete = true;
    }
    Ok(())
}

/// Removes the outputs this merge created. An output whose entry is now a different
/// file, or cannot be checked, is left in place, because it is not this merge's to
/// remove. Every file left is named in the error.
fn rollback(created: &[CreatedFile], error: &str) -> String {
    let mut kept = Vec::new();
    for file in created.iter().rev() {
        match std::fs::symlink_metadata(&file.path) {
            Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {}
            Ok(metadata) if file.is_still_ours(&metadata) => {
                if std::fs::remove_file(&file.path).is_err() && file.path.exists() {
                    kept.push(file.path.display().to_string());
                }
            }
            _ => kept.push(file.path.display().to_string()),
        }
    }
    if kept.is_empty() {
        format!("{error}; no merged document was kept")
    } else {
        crate::protection::unprotected(format!(
            "{error}; {} file(s) were left in place, not removed: {}. Move or delete them \
             before merging again",
            kept.len(),
            kept.join(", ")
        ))
    }
}

fn run(state: &GuiState) -> Result<String, String> {
    let directory = initial_directory(state.save_path.borrow().as_deref());
    let data = OpenFileRequest {
        title: "Mail Merge: choose the data file".into(),
        initial_directory: directory.clone(),
        suggested_name: None,
        filters: vec![FileFilter::new("CSV data", ["csv"]).map_err(|e| e.to_string())?],
    };
    let Some(csv) = state.dialogs.open_file(&data).map_err(|e| e.to_string())? else {
        return Ok("Mail merge cancelled".into());
    };
    let title = state.current.borrow().title.clone();
    let save = SaveFileRequest {
        title: "Mail Merge: name the merged documents".into(),
        initial_directory: directory,
        suggested_name: Some(format!("{}.docx", docx_export::file_stem(&title))),
        filters: vec![FileFilter::new("Word document", ["docx"]).map_err(|e| e.to_string())?],
    };
    let Some(base) = state.dialogs.save_file(&save).map_err(|e| e.to_string())? else {
        return Ok("Mail merge cancelled".into());
    };
    let merged = merge_to_files(&state.current.borrow(), &csv, &base)?;
    let folder = base.parent().unwrap_or(Path::new("."));
    let status = format!(
        "Merged {} documents into {}",
        merged.written.len(),
        folder.display()
    );
    if merged.leftovers.is_empty() {
        Ok(crate::protection::unprotected(status))
    } else {
        Ok(crate::protection::unprotected(format!(
            "{status}. Could not remove staging files that hold merged copies; delete them: {}",
            merged.leftovers.join(", ")
        )))
    }
}

/// Connect the mail-merge callback.
pub(crate) fn wire(app: &WriterApp, state: &Rc<GuiState>) {
    let (state, weak) = (state.clone(), app.as_weak());
    app.on_mail_merge(move || {
        let Some(app) = weak.upgrade() else { return };
        let allowed = state
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .invoke(&CommandInvocation::new(COMMAND_ID, InvocationSource::Menu));
        if allowed.is_err() {
            app.set_status_right("Add content before running a mail merge".into());
            return;
        }
        let status = run(&state).unwrap_or_else(|error| format!("Mail merge failed: {error}"));
        app.set_status_left(status.into());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn letter(text: &str) -> WriterDocument {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![loom_writer_core::RichBlock::new(1, "paragraph", text)];
        doc
    }

    #[test]
    fn merged_files_are_numbered_and_never_replace_others() {
        let dir = scratch("loom-writer-merge");
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\nBo\n").expect("csv");
        let doc = letter("Hi {{name}}");

        let base = dir.join("letter.docx");
        let merged = merge_to_files(&doc, &csv, &base).expect("merge");
        assert_eq!(
            merged.written,
            [dir.join("letter-1.docx"), dir.join("letter-2.docx")]
        );
        assert!(merged.leftovers.is_empty(), "{:?}", merged.leftovers);
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            names.iter().all(|name| !name.starts_with(".loom-merge")),
            "no staging folder is left: {names:?}"
        );
        assert!(merge_to_files(&doc, &csv, &base).is_err(), "no overwrite");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_long_output_name_is_staged_and_published() {
        // 247 bytes: a name a 255-byte file system accepts, with room for no suffix.
        let dir = scratch("loom-merge-long");
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\n").expect("csv");
        let base = dir.join(format!("{}.docx", "a".repeat(240)));
        let merged = merge_to_files(&letter("Hi {{name}}"), &csv, &base)
            .expect("a near-limit name must merge");
        assert_eq!(merged.written.len(), 1);
        assert!(merged.written[0].exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_staged_document_is_written_to_disk_under_a_short_name() {
        let dir = scratch("loom-merge-stage");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let staged = staging.stage(0, b"serialized").expect("stage");
        assert_eq!(staged.file_name().and_then(|n| n.to_str()), Some("0.tmp"));
        assert_eq!(std::fs::read(&staged).expect("read"), b"serialized");
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_symlink_at_the_old_staging_name_is_never_followed() {
        let dir = scratch("loom-merge-symlink");
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"someone else's work").expect("victim");
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\n").expect("csv");
        // The staging names used before, which an attacker in this folder could
        // predict from the process id and a small sequence number.
        for sequence in 0..200 {
            let planted = dir.join(format!(
                ".letter-1.docx.merge-{}-{sequence}.tmp",
                std::process::id()
            ));
            std::os::unix::fs::symlink(&victim, &planted).expect("plant symlink");
        }

        let base = dir.join("letter.docx");
        let merged = merge_to_files(&letter("Hi {{name}}"), &csv, &base).expect("merge");
        assert_eq!(merged.written.len(), 1);
        assert_eq!(
            std::fs::read(&victim).expect("read victim"),
            b"someone else's work",
            "the symlink target is untouched"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_file_created_after_the_check_is_never_replaced() {
        let dir = scratch("loom-merge-race");
        let taken = dir.join("late.docx");
        std::fs::write(&taken, b"someone else's work").expect("existing file");

        let mut staging = Staging::create(&dir).expect("staging folder");
        let staged = staging.stage(0, b"merged").expect("stage");
        let mut created = Vec::new();
        let error =
            publish(&staged, &taken, &mut created, hard_link_at).expect_err("no-replace publish");
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(std::fs::read(&taken).expect("read"), b"someone else's work");
        assert!(staging.finish().is_empty(), "staging is cleaned up");
        let leftovers = std::fs::read_dir(&dir).expect("list").count();
        assert_eq!(leftovers, 1, "only the existing file is left");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn publishing_without_hard_links_copies_exclusively() {
        let dir = scratch("loom-merge-copy");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let staged = staging.stage(0, b"merged bytes").expect("stage");
        let target = dir.join("letter-1.docx");
        let no_links = |_: &Path, _: &Path| -> std::io::Result<()> {
            Err(std::io::ErrorKind::PermissionDenied.into())
        };
        let mut created = Vec::new();
        publish(&staged, &target, &mut created, no_links).expect("copy fallback");
        assert_eq!(std::fs::read(&target).expect("read"), b"merged bytes");
        assert_eq!(created.len(), 1, "the copy is tracked for rollback");

        let again = publish(&staged, &target, &mut Vec::new(), no_links);
        assert!(again.is_err_and(|error| error.contains("already exists")));
        assert_eq!(std::fs::read(&target).expect("read"), b"merged bytes");
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_failed_batch_removes_the_outputs_it_wrote() {
        let dir = scratch("loom-merge-batch");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let first = dir.join("letter-1.docx");
        let second = dir.join("letter-2.docx");
        std::fs::write(&second, b"taken").expect("collision");
        let pairs = [
            (staging.stage(0, b"one").expect("stage"), first.clone()),
            (staging.stage(1, b"two").expect("stage"), second.clone()),
        ];

        let error = commit_all(&pairs).expect_err("second output collides");
        assert!(error.contains("already exists"), "{error}");
        assert!(error.contains("no merged document was kept"), "{error}");
        assert!(!first.exists(), "the first output was rolled back");
        assert_eq!(std::fs::read(&second).expect("read"), b"taken");

        // With the collision gone, the same names merge cleanly.
        std::fs::remove_file(&second).expect("clear collision");
        assert_eq!(commit_all(&pairs).expect("retry").len(), 2);
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rollback_without_a_file_identity_removes_only_unchanged_outputs() {
        let dir = scratch("loom-merge-contents");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let kept = dir.join("letter-1.docx");
        let removed = dir.join("letter-2.docx");
        let mut created = Vec::new();
        for (index, target) in [&kept, &removed].into_iter().enumerate() {
            let staged = staging.stage(index, b"merged").expect("stage");
            publish(&staged, target, &mut created, |_, _| {
                Err(std::io::ErrorKind::Unsupported.into())
            })
            .expect("publish by copy");
        }
        for file in &mut created {
            file.identity = None;
        }
        std::fs::write(&kept, b"someone else's work").expect("replacement");

        let message = rollback(&created, "the third output failed");
        assert!(!removed.exists(), "an unchanged output is rolled back");
        assert_eq!(std::fs::read(&kept).expect("read"), b"someone else's work");
        assert!(message.contains("letter-1.docx"), "{message}");
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn rollback_keeps_an_output_that_was_replaced_after_it_was_written() {
        let dir = scratch("loom-merge-identity");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let output = dir.join("letter-1.docx");
        let staged = staging.stage(0, b"merged").expect("stage");
        let mut created = Vec::new();
        publish(&staged, &output, &mut created, hard_link_at).expect("publish");

        // Another participant replaces the output. The old file stays open, so the
        // replacement cannot reuse its inode.
        let original = File::open(&output).expect("open original");
        std::fs::remove_file(&output).expect("remove original");
        std::fs::write(&output, b"someone else's work").expect("replacement");

        let message = rollback(&created, "the second output failed");
        assert_eq!(
            std::fs::read(&output).expect("read"),
            b"someone else's work",
            "the replacement is not this merge's to remove"
        );
        assert!(message.contains("letter-1.docx"), "{message}");
        assert!(message.contains("left in place"), "{message}");
        drop(original);
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_stale_staging_folder_from_an_interrupted_merge_is_reclaimed() {
        let dir = scratch("loom-merge-reclaim");
        // A merge that stopped after staging a plaintext document. Dropping its
        // handles releases the lock, as the end of a process does.
        let mut interrupted = Staging::create(&dir).expect("staging folder");
        interrupted
            .stage(0, b"plaintext of an interrupted merge")
            .expect("stage");
        drop(interrupted);
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\n").expect("csv");

        let merged =
            merge_to_files(&letter("Hi {{name}}"), &csv, &dir.join("letter.docx")).expect("merge");
        assert!(merged.leftovers.is_empty(), "{:?}", merged.leftovers);
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            names.iter().all(|name| !name.starts_with(".loom-merge")),
            "the stale folder is reclaimed: {names:?}"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_running_merge_keeps_its_staging_folder() {
        let dir = scratch("loom-merge-live");
        let mut live = Staging::create(&dir).expect("staging folder");
        let staged = live.stage(0, b"in use").expect("stage");
        assert!(reclaim_stale_staging(&dir).is_empty());
        assert!(staged.exists(), "a locked folder is never reclaimed");
        assert!(live.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_folder_that_is_not_this_programs_is_never_touched() {
        let dir = scratch("loom-merge-foreign");
        // The right name shape, but no lock file.
        let unlocked = dir.join(".loom-merge-1-1");
        std::fs::create_dir(&unlocked).expect("folder");
        std::fs::write(unlocked.join("0.tmp"), b"someone's file").expect("file");
        // A lock file without this program's mark.
        let unmarked = dir.join(".loom-merge-2-2");
        std::fs::create_dir(&unmarked).expect("folder");
        std::fs::write(unmarked.join(STAGING_LOCK), b"not ours").expect("lock");
        std::fs::write(unmarked.join("0.tmp"), b"someone's file").expect("file");
        // A marked, unlocked folder that also holds a file this program never writes.
        let foreign_file = dir.join(".loom-merge-3-3");
        std::fs::create_dir(&foreign_file).expect("folder");
        std::fs::write(foreign_file.join(STAGING_LOCK), STAGING_MARK).expect("lock");
        std::fs::write(foreign_file.join("0.tmp"), b"staged").expect("file");
        std::fs::write(foreign_file.join("notes.txt"), b"not ours").expect("file");

        assert!(reclaim_stale_staging(&dir).is_empty());
        assert!(unlocked.join("0.tmp").exists());
        assert!(unmarked.join("0.tmp").exists());
        assert!(foreign_file.join("0.tmp").exists());
        assert!(foreign_file.join("notes.txt").exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_published_output_takes_the_mode_of_an_ordinary_new_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("loom-merge-mode");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let staged = staging.stage(0, b"merged").expect("stage");
        let reference = dir.join("reference.docx");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&reference)
            .expect("reference file");
        let target = dir.join("letter-1.docx");
        let mut created = Vec::new();
        publish(&staged, &target, &mut created, hard_link_at).expect("publish");

        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(
            mode(&target),
            mode(&reference),
            "the output takes the mode of an ordinary new file"
        );
        assert_eq!(std::fs::read(&target).expect("read output"), b"merged");
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_staging_entry_that_cannot_be_removed_is_named() {
        let dir = scratch("loom-merge-cleanup");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let staged = staging.stage(0, b"plaintext").expect("stage");
        // Replace the staged file with a non-empty folder, which cannot be removed
        // as a file.
        std::fs::remove_file(&staged).expect("remove staged file");
        std::fs::create_dir(&staged).expect("folder in its place");
        std::fs::write(staged.join("inner"), b"x").expect("inner file");

        let leftovers = staging.finish();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
        assert!(leftovers[0].contains("0.tmp"), "{leftovers:?}");
        std::fs::remove_dir_all(dir).ok();
    }
}
