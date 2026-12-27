//! "Mail Merge": pick a CSV, pick a file name, and get one Word document per
//! record beside it. The merge itself lives in `loom_writer_core`.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use loom_command::{CommandInvocation, InvocationSource};
use loom_desktop::{FileFilter, OpenFileRequest, SaveFileRequest};
use loom_writer_core::{export_docx, merge_records, WriterDocument};
use slint::ComponentHandle;

use super::{docx_export, initial_directory, GuiState, WriterApp};

pub(crate) const COMMAND_ID: &str = "file.mail_merge";

/// What a merge wrote, and the staging entries it could not remove or that earlier
/// merges left behind. Staging holds plaintext copies of the merged documents, so
/// those are reported by name.
struct Merged {
    written: Vec<PathBuf>,
    notes: Leftovers,
}

/// Staging entries that a merge could not account for. Staging holds plaintext
/// copies of merged documents, so each is named, and each kind says what is known.
#[derive(Default)]
struct Leftovers {
    /// Entries this merge created and could not remove. The merge has ended.
    unremoved: Vec<String>,
    /// Earlier staging folders found but not opened. A merge elsewhere may still use one.
    unverified: Vec<String>,
    /// Failures to list or inspect the output folder for earlier staging folders.
    scan_errors: Vec<String>,
}

impl Leftovers {
    fn is_empty(&self) -> bool {
        self.unremoved.is_empty() && self.unverified.is_empty() && self.scan_errors.is_empty()
    }

    /// One sentence per kind of leftover, for the status line and for errors.
    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.unremoved.is_empty() {
            parts.push(format!(
                "Could not remove staging files from this merge, which has ended; delete them: {}",
                self.unremoved.join(", ")
            ));
        }
        if !self.unverified.is_empty() {
            parts.push(format!(
                "Earlier staging folders were found but not opened, so their state is unknown. \
                 Before deleting any, confirm that no merge is using it: {}",
                self.unverified.join(", ")
            ));
        }
        if !self.scan_errors.is_empty() {
            parts.push(format!(
                "Could not check the output folder for earlier staging folders, which may hold \
                 plaintext copies: {}",
                self.scan_errors.join(", ")
            ));
        }
        parts.join(". ")
    }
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
    let parent = base
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // Staging folders from earlier merges are named and never removed: a name is
    // not proof that a folder belongs to this program, or to a merge that has ended.
    let mut notes = Leftovers::default();
    find_leftover_staging(parent, &mut notes);
    if let Some(taken) = targets.iter().find(|path| path.exists()) {
        return Err(with_notes(
            format!("{} already exists", taken.display()),
            &notes,
        ));
    }
    let mut staging = Staging::create(parent).map_err(|error| with_notes(error, &notes))?;
    let outcome = stage_and_commit(&mut staging, &merged, &targets);
    notes.unremoved.extend(staging.finish());
    match outcome {
        Ok(written) => Ok(Merged { written, notes }),
        Err(error) => Err(with_notes(error, &notes)),
    }
}

/// Adds what the merge could not account for to an error message.
fn with_notes(error: String, notes: &Leftovers) -> String {
    if notes.is_empty() {
        error
    } else {
        format!("{error}. {}", notes.describe())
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
    staging.verify()?;
    commit_all(&pairs)
}

/// Name prefix of a staging folder. Only this program creates folders with it.
const STAGING_PREFIX: &str = ".loom-merge-";

/// A private directory, created beside the outputs, that holds each serialized
/// document until every export has succeeded. The directory and its files are
/// created exclusively, and the directory is owner-only where the platform allows,
/// so nothing already in the folder is followed or reused.
struct Staging {
    dir: PathBuf,
    /// Held for the merge's whole life. On Windows it is opened without delete sharing,
    /// so the folder cannot be renamed or removed while the merge runs.
    folder: File,
    /// The identity of the folder this merge created. A path that names any other
    /// folder is never written to or removed from.
    identity: FolderId,
    files: Vec<PathBuf>,
    /// The mode of an ordinary new file, or `None` where modes do not apply. It is
    /// applied to each staged file through the handle that created it.
    mode: Option<u32>,
}

impl Staging {
    fn create(parent: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let process = std::process::id();
        for _ in 0..1000 {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!("{STAGING_PREFIX}{process}-{sequence}"));
            match create_private_dir(&dir) {
                Ok((folder, identity)) => {
                    let mode = match ordinary_mode(&dir) {
                        Ok(mode) => mode,
                        Err(error) => {
                            drop(folder);
                            let _ = std::fs::remove_dir(&dir);
                            return Err(error);
                        }
                    };
                    return Ok(Self {
                        dir,
                        folder,
                        identity,
                        files: Vec::new(),
                        mode,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(format!("create {}: {error}", dir.display())),
            }
        }
        Err("could not create a staging folder for the merge".into())
    }

    /// Writes `bytes` to a new file named for its position, and returns its path.
    /// The name is short and independent of the output name, so it always fits.
    fn stage(&mut self, index: usize, bytes: &[u8]) -> Result<PathBuf, String> {
        self.verify()?;
        let path = self.dir.join(format!("{index}.tmp"));
        let mut file = create_private_file(&path)
            .map_err(|error| format!("write {}: {error}", path.display()))?;
        // Recorded as soon as the file exists, so a partial write is removed too.
        self.files.push(path.clone());
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("write {}: {error}", path.display()))?;
        // Through this handle, which created the file, so no later open by name
        // can reach a different object.
        if let Some(mode) = self.mode {
            set_mode(&file, mode).map_err(|error| format!("write {}: {error}", path.display()))?;
        }
        Ok(path)
    }

    /// Refuses to continue when the staging path no longer names the folder this merge
    /// created, so nothing is written to or removed from a replacement.
    fn verify(&self) -> Result<(), String> {
        match open_folder(&self.dir) {
            Ok((_, identity)) if identity == self.identity => Ok(()),
            _ => Err(format!(
                "{} was replaced during the merge; nothing more is written there",
                self.dir.display()
            )),
        }
    }

    /// Removes the staged files and their folder. Returns each entry that could
    /// not be removed; an empty list means nothing was left behind.
    fn finish(self) -> Vec<String> {
        if let Err(error) = self.verify() {
            // Nothing in a replaced folder is this merge's to remove.
            return vec![format!("{} ({error})", self.dir.display())];
        }
        let mut leftovers = Vec::new();
        for file in &self.files {
            if let Err(error) = std::fs::remove_file(file) {
                if file.exists() {
                    leftovers.push(format!("{} ({error})", file.display()));
                }
            }
        }
        // The folder handle is closed first: Windows refuses to remove a folder that a
        // handle without delete sharing still holds.
        let Self { dir, folder, .. } = self;
        drop(folder);
        if leftovers.is_empty() {
            if let Err(error) = std::fs::remove_dir(&dir) {
                leftovers.push(format!("{} ({error})", dir.display()));
            }
        }
        leftovers
    }
}

/// Records the earlier staging folders in `parent`. Nothing in them is opened or
/// removed: a folder may belong to a merge that is still running. A failure to list
/// or inspect the folder is recorded as well, so an unchecked folder never reads as clear.
fn find_leftover_staging(parent: &Path, notes: &mut Leftovers) {
    let listing = match std::fs::read_dir(parent) {
        Ok(listing) => listing,
        Err(error) => {
            notes
                .scan_errors
                .push(format!("{} ({error})", parent.display()));
            return;
        }
    };
    for entry in listing {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                notes
                    .scan_errors
                    .push(format!("{} ({error})", parent.display()));
                continue;
            }
        };
        let path = entry.path();
        let staging_name = entry
            .file_name()
            .to_str()
            .is_some_and(is_staging_folder_name);
        if !staging_name {
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {
                notes.unverified.push(path.display().to_string());
            }
            Ok(_) => {}
            Err(error) => notes
                .scan_errors
                .push(format!("{} ({error})", path.display())),
        }
    }
}

/// Whether `name` is the name of a staging folder this program creates.
fn is_staging_folder_name(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX)
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(process, sequence)| is_digits(process) && is_digits(sequence))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The identity of a folder: its volume and file index. Two handles name the same
/// folder exactly when these match.
type FolderId = (u64, u64);

/// Opens the folder at `path` without following a symbolic link or reparse point, and
/// checks that it is a plain folder. Unix: the handle must name the folder the path
/// named before it was opened.
#[cfg(unix)]
fn open_folder(path: &Path) -> std::io::Result<(File, FolderId)> {
    use std::os::unix::fs::MetadataExt;
    let named = std::fs::symlink_metadata(path)?;
    if !named.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a folder",
            path.display()
        )));
    }
    let folder = File::open(path)?;
    let opened = folder.metadata()?;
    if !opened.is_dir() || (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
        return Err(std::io::Error::other(format!(
            "{} was replaced while it was opened",
            path.display()
        )));
    }
    Ok((folder, (opened.dev(), opened.ino())))
}

/// Windows: the folder is opened without following a reparse point, and with delete
/// sharing withheld, so no rename or removal of it can succeed while the handle lives.
#[cfg(windows)]
fn open_folder(path: &Path) -> std::io::Result<(File, FolderId)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let information = windows_folder_info::by_handle(folder.as_raw_handle())?;
    if information.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || information.attributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(std::io::Error::other(format!(
            "{} is not a plain folder",
            path.display()
        )));
    }
    let index = (u64::from(information.index_high) << 32) | u64::from(information.index_low);
    Ok((folder, (u64::from(information.volume_serial), index)))
}

#[cfg(windows)]
mod windows_folder_info {
    use std::os::windows::io::RawHandle;

    /// `BY_HANDLE_FILE_INFORMATION`, laid out as documented. Only some fields are read.
    #[repr(C)]
    #[derive(Default)]
    pub(super) struct ByHandleInformation {
        pub(super) attributes: u32,
        _times: [u32; 6],
        pub(super) volume_serial: u32,
        _size: [u32; 2],
        _links: u32,
        pub(super) index_high: u32,
        pub(super) index_low: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        #[link_name = "GetFileInformationByHandle"]
        fn get_file_information_by_handle(
            file: RawHandle,
            information: *mut ByHandleInformation,
        ) -> i32;
    }

    pub(super) fn by_handle(file: RawHandle) -> std::io::Result<ByHandleInformation> {
        let mut information = ByHandleInformation::default();
        // SAFETY: `file` is an open handle that outlives the call, and `information` is a
        // valid, zero-initialised buffer of the documented layout.
        let ok = unsafe { get_file_information_by_handle(file, &mut information) };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(information)
        }
    }
}

/// Creates the staging folder, owner-only where modes apply, and returns it open with
/// its identity.
#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<(File, FolderId)> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().mode(0o700).create(dir)?;
    // The umask can remove owner access from a new folder. Owner access is restored
    // through a handle to this folder, never by a path that might name another.
    let made = open_folder(dir).and_then(|(folder, id)| {
        folder.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        Ok((folder, id))
    });
    if made.is_err() {
        let _ = std::fs::remove_dir(dir);
    }
    made
}

#[cfg(windows)]
fn create_private_dir(dir: &Path) -> std::io::Result<(File, FolderId)> {
    std::fs::create_dir(dir)?;
    let made = open_folder(dir);
    if made.is_err() {
        let _ = std::fs::remove_dir(dir);
    }
    made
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

/// Publishes each staged document at its target name, or reports what was written
/// when one fails. Outputs are never deleted: a name can be replaced by another
/// participant at any time, so a later deletion could remove a file Writer did not
/// create. The outputs written are returned, or named in the error.
fn commit_all(pairs: &[(PathBuf, PathBuf)]) -> Result<Vec<PathBuf>, String> {
    let mut created = Vec::with_capacity(pairs.len());
    for (staged, target) in pairs {
        if let Err(error) = publish(staged, target, &mut created, hard_link_at) {
            return Err(kept_outputs(&created, &error));
        }
    }
    Ok(created)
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
///
/// The staged file already has the ordinary mode: it was set through the handle that
/// created the file, so the output takes that mode without a second open by name.
fn publish(
    staged: &Path,
    target: &Path,
    created: &mut Vec<PathBuf>,
    link: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    match link(staged, target) {
        Ok(()) => {
            created.push(target.to_path_buf());
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(format!("{} already exists", target.display()))
        }
        Err(_) => copy_new(staged, target, created),
    }
}

/// The mode of an ordinary new file in `folder`, which the umask decides. It is read
/// from a probe that this call creates exclusively, and the probe is removed only
/// when this call created it: an entry already there is never removed.
#[cfg(unix)]
fn ordinary_mode(folder: &Path) -> Result<Option<u32>, String> {
    use std::os::unix::fs::PermissionsExt;
    let probe = folder.join("mode-probe");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|error| format!("write {}: {error}", probe.display()))?;
    let mode = file
        .metadata()
        .map(|metadata| metadata.permissions().mode() & 0o777);
    drop(file);
    let removed = std::fs::remove_file(&probe);
    let mode = mode.map_err(|error| format!("write {}: {error}", probe.display()))?;
    removed.map_err(|error| format!("write {}: {error}", probe.display()))?;
    Ok(Some(mode))
}

#[cfg(not(unix))]
fn ordinary_mode(_folder: &Path) -> Result<Option<u32>, String> {
    Ok(None)
}

#[cfg(unix)]
fn set_mode(file: &File, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_file: &File, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// Creates `target` exclusively and copies `staged` into it. The target is recorded
/// before any byte is copied, so a partial copy is reported as an output left behind.
fn copy_new(staged: &Path, target: &Path, created: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => format!("{} already exists", target.display()),
            _ => format!("write {}: {error}", target.display()),
        })?;
    created.push(target.to_path_buf());
    let mut source =
        File::open(staged).map_err(|error| format!("read {}: {error}", staged.display()))?;
    std::io::copy(&mut source, &mut file)
        .and_then(|_| file.sync_all())
        .map_err(|error| format!("write {}: {error}", target.display()))
}

/// Names the outputs a failed merge left in place. Nothing is removed.
fn kept_outputs(created: &[PathBuf], error: &str) -> String {
    if created.is_empty() {
        return format!("{error}; no merged document was kept");
    }
    let names: Vec<String> = created
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    crate::protection::unprotected(format!(
        "{error}; {} file(s) were written and left in place, not removed: {}. Check them, \
         then move or delete them before merging again",
        names.len(),
        names.join(", ")
    ))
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
    if merged.notes.is_empty() {
        Ok(crate::protection::unprotected(status))
    } else {
        Ok(crate::protection::unprotected(format!(
            "{status}. {}",
            merged.notes.describe()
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
        assert!(merged.notes.is_empty(), "{}", merged.notes.describe());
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
        assert_eq!(created.len(), 1, "the copy is recorded as written");

        let again = publish(&staged, &target, &mut Vec::new(), no_links);
        assert!(again.is_err_and(|error| error.contains("already exists")));
        assert_eq!(std::fs::read(&target).expect("read"), b"merged bytes");
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_failed_batch_keeps_and_names_the_outputs_it_wrote() {
        let dir = scratch("loom-merge-batch");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let first_staged = staging.stage(0, b"one").expect("stage");
        let second_staged = staging.stage(1, b"two").expect("stage");
        let first = dir.join("letter-1.docx");
        let second = dir.join("letter-2.docx");
        std::fs::write(&second, b"someone else's file").expect("taken name");

        let error = commit_all(&[
            (first_staged, first.clone()),
            (second_staged, second.clone()),
        ])
        .expect_err("the second output is taken");
        assert!(error.contains("already exists"), "{error}");
        assert!(error.contains("left in place"), "{error}");
        assert!(error.contains(&first.display().to_string()), "{error}");
        assert_eq!(std::fs::read(&first).expect("kept output"), b"one");
        assert_eq!(
            std::fs::read(&second).expect("replacement"),
            b"someone else's file"
        );
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_target_is_never_written_through() {
        let dir = scratch("loom-merge-target-symlink");
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"private").expect("victim");
        std::fs::set_permissions(&victim, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .expect("victim mode");
        let target = dir.join("letter-1.docx");
        std::os::unix::fs::symlink(&victim, &target).expect("planted symlink");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let staged = staging.stage(0, b"merged").expect("stage");

        let error = publish(&staged, &target, &mut Vec::new(), hard_link_at)
            .expect_err("the planted entry blocks the output");
        assert!(error.contains("already exists"), "{error}");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&victim)
            .expect("victim")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the symlink target keeps its mode");
        assert_eq!(std::fs::read(&victim).expect("victim"), b"private");
        assert!(staging.finish().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_stale_staging_folder_is_named_and_left_in_place() {
        let dir = scratch("loom-merge-stale");
        // What an interrupted merge leaves behind.
        let stale = dir.join(".loom-merge-1-1");
        std::fs::create_dir(&stale).expect("stale folder");
        std::fs::write(stale.join("0.tmp"), b"plaintext of an interrupted merge").expect("file");
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\n").expect("csv");

        let merged =
            merge_to_files(&letter("Hi {{name}}"), &csv, &dir.join("letter.docx")).expect("merge");
        assert_eq!(merged.written.len(), 1);
        assert_eq!(merged.notes.unverified, [stale.display().to_string()]);
        assert!(merged.notes.unremoved.is_empty());
        assert!(
            !merged.notes.describe().contains("delete them"),
            "an unverified folder is never presented as safe to delete"
        );
        assert!(
            stale.join("0.tmp").exists(),
            "an entry this merge did not create is never removed"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_leftover_staging_folder_is_named_when_the_destination_is_taken() {
        let dir = scratch("loom-merge-taken");
        let stale = dir.join(".loom-merge-2-2");
        std::fs::create_dir(&stale).expect("stale folder");
        std::fs::write(stale.join("0.tmp"), b"plaintext").expect("file");
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\n").expect("csv");
        std::fs::write(dir.join("letter-1.docx"), b"existing").expect("taken name");

        let error = merge_to_files(&letter("Hi {{name}}"), &csv, &dir.join("letter.docx"))
            .err()
            .expect("the name is taken");
        assert!(error.contains("already exists"), "{error}");
        assert!(error.contains(&stale.display().to_string()), "{error}");
        assert!(stale.join("0.tmp").exists());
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

    #[cfg(unix)]
    #[test]
    fn a_mode_probe_never_removes_an_entry_it_did_not_create() {
        let dir = scratch("loom-merge-probe");
        let planted = dir.join("mode-probe");
        std::fs::write(&planted, b"not ours").expect("planted entry");
        assert!(ordinary_mode(&dir).is_err(), "the probe name is taken");
        assert_eq!(std::fs::read(&planted).expect("still there"), b"not ours");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_scan_that_cannot_list_the_output_folder_is_reported() {
        let dir = scratch("loom-merge-scan");
        let not_a_folder = dir.join("plain-file");
        std::fs::write(&not_a_folder, b"x").expect("file");
        let mut notes = Leftovers::default();
        find_leftover_staging(&not_a_folder, &mut notes);
        assert_eq!(notes.scan_errors.len(), 1, "{}", notes.describe());
        assert!(notes.unverified.is_empty());
        assert!(
            notes.describe().contains("Could not check"),
            "{}",
            notes.describe()
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_replaced_staging_folder_receives_no_more_output() {
        let dir = scratch("loom-merge-replaced");
        let mut staging = Staging::create(&dir).expect("staging folder");
        let folder = staging.dir.clone();
        staging.stage(0, b"first").expect("stage");
        // Another participant tries to rename the folder away and put their own at the name.
        let moved = std::fs::rename(&folder, dir.join("moved-away"));
        if moved.is_ok() {
            std::fs::create_dir(&folder).expect("replacement");
            std::fs::write(folder.join("0.tmp"), b"not ours").expect("planted");
            assert!(
                staging.stage(1, b"second").is_err(),
                "no output is staged into a replaced folder"
            );
            assert!(!folder.join("1.tmp").exists());
            let leftovers = staging.finish();
            assert_eq!(leftovers.len(), 1, "{leftovers:?}");
            assert_eq!(
                std::fs::read(folder.join("0.tmp")).expect("unrelated file"),
                b"not ours",
                "an unrelated file in the replacement is untouched"
            );
        } else {
            // Windows: the open folder cannot be renamed away, so the path keeps naming
            // the merge's own folder for as long as the merge runs.
            if !cfg!(windows) {
                panic!("rename refused where it should succeed: {moved:?}");
            }
            staging
                .stage(1, b"second")
                .expect("the held folder is still the merge's own");
            assert!(staging.finish().is_empty());
            assert!(!folder.exists(), "the merge removes its own folder");
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn opening_a_staging_folder_never_follows_a_symbolic_link() {
        let dir = scratch("loom-merge-symlink-folder");
        let target = dir.join("unrelated.txt");
        std::fs::write(&target, b"x").expect("unrelated file");
        let link = dir.join(".loom-merge-9-9");
        make_file_link(&target, &link);

        assert!(
            open_folder(&link).is_err(),
            "a link is never opened as a folder"
        );
        assert_eq!(std::fs::read(&target).expect("target"), b"x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640))
                .expect("mode");
            assert!(open_folder(&link).is_err());
            assert_eq!(
                std::fs::metadata(&target)
                    .expect("metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o640,
                "the link's target is not changed"
            );
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    fn make_file_link(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).expect("symlink");
    }

    #[cfg(windows)]
    fn make_file_link(target: &Path, link: &Path) {
        std::os::windows::fs::symlink_file(target, link).expect("symlink");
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
