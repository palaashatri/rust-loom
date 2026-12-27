use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{
    apply_mode, check_fail_point, ExistingDest, FailPoint, Result, StorageError, TMP_COUNTER,
};

#[cfg(unix)]
const O_NOFOLLOW: i32 = {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        0x0100
    }
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "m68k",
            target_arch = "powerpc",
            target_arch = "powerpc64"
        )
    ))]
    {
        0o100000
    }
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        not(any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "m68k",
            target_arch = "powerpc",
            target_arch = "powerpc64"
        ))
    ))]
    {
        0o400000
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        0
    }
};

fn open_pinned_destination(path: &Path, existing: &ExistingDest) -> Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NOFOLLOW)
            .open(path)
            .map_err(|error| {
                if error.kind() == ErrorKind::InvalidInput
                    || matches!(error.raw_os_error(), Some(libc_eloop) if is_eloop(libc_eloop))
                {
                    StorageError::UnsafePath(format!(
                        "destination '{}' changed to a symlink before in-place open",
                        path.display()
                    ))
                } else {
                    StorageError::from(error)
                }
            })?;
        let meta = file.metadata()?;
        if !meta.is_file() || (meta.dev(), meta.ino()) != (existing.dev, existing.ino) {
            return Err(StorageError::UnsafePath(format!(
                "destination '{}' changed identity or type before in-place open",
                path.display()
            )));
        }
        Ok(file)
    }

    #[cfg(windows)]
    {
        crate::windows_replace::open_pinned_regular_file(path, existing.win_id).map_err(|error| {
            if error.kind() == ErrorKind::InvalidInput {
                StorageError::UnsafePath(format!(
                    "destination '{}' changed identity or type before in-place open",
                    path.display()
                ))
            } else {
                StorageError::from(error)
            }
        })
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = existing;
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        if !file.metadata()?.is_file() {
            return Err(StorageError::UnsafePath(format!(
                "destination '{}' is not a regular file",
                path.display()
            )));
        }
        Ok(file)
    }
}

#[cfg(unix)]
fn is_eloop(errno: i32) -> bool {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        errno == 62
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        errno == 40
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        let _ = errno;
        false
    }
}

/// Copy the destination into a new 0600 recovery file. Returns its path (used
/// only for cleanup and error messages) and the handle this function created
/// and wrote, rewound to the start. Restores use that handle rather than the
/// path, because the path can be swapped once the copy is written.
fn create_recovery_backup(file: &mut File, parent: &Path) -> Result<(PathBuf, File)> {
    let count = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let backup_path = parent.join(format!(".loom-backup-{pid}-{count}-{now}"));
    let outcome = (|| -> Result<File> {
        file.seek(SeekFrom::Start(0))?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut backup = options.open(&backup_path)?;
        io::copy(file, &mut backup)?;
        backup.flush()?;
        backup.sync_all()?;
        backup.seek(SeekFrom::Start(0))?;
        Ok(backup)
    })();
    match outcome {
        Ok(backup) => {
            #[cfg(unix)]
            sync_parent_dir(parent);
            Ok((backup_path, backup))
        }
        Err(error) => {
            let _ = fs::remove_file(&backup_path);
            Err(error)
        }
    }
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) {
    let sync_dir: &Path = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let _ = File::open(sync_dir).and_then(|d| d.sync_all());
}

fn restore_from_backup(file: &mut File, backup: &mut File, mode: Option<u32>) -> Result<()> {
    check_fail_point(FailPoint::RestoreFromBackup)?;
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    backup.seek(SeekFrom::Start(0))?;
    io::copy(backup, file)?;
    file.flush()?;
    if let Some(mode) = mode {
        apply_mode(file, mode)?;
    }
    file.sync_all()?;
    Ok(())
}

pub(crate) fn write_in_place(
    path: &Path,
    parent: &Path,
    data: &[u8],
    existing: &ExistingDest,
) -> Result<()> {
    write_in_place_with_writer(path, parent, data, existing, |file, bytes| {
        file.write_all(bytes)?;
        file.flush()?;
        Ok(())
    })
}

pub(crate) fn write_in_place_with_writer<F>(
    path: &Path,
    parent: &Path,
    data: &[u8],
    existing: &ExistingDest,
    write_fn: F,
) -> Result<()>
where
    F: FnOnce(&mut File, &[u8]) -> Result<()>,
{
    let mut file = open_pinned_destination(path, existing)?;
    let (backup_path, mut backup) = create_recovery_backup(&mut file, parent)?;

    if let Err(error) = check_fail_point(FailPoint::DuringWrite)
        .and_then(|()| check_fail_point(FailPoint::BeforeRename))
    {
        drop(backup);
        let _ = fs::remove_file(&backup_path);
        return Err(error);
    }

    let write_outcome = (|| -> Result<()> {
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        write_fn(&mut file, data)?;
        if let Some(mode) = existing.mode {
            apply_mode(&file, mode)?;
        }
        check_fail_point(FailPoint::BeforeSync)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(write_err) = write_outcome {
        if let Err(restore_err) = restore_from_backup(&mut file, &mut backup, existing.mode) {
            // The backup path may now name other bytes or nothing. The open
            // handle still holds the original bytes, so copy them into a new
            // exclusively created file. That path lives in the same folder and
            // can be replaced after this returns, so it is not called verified.
            let preserved = match create_recovery_backup(&mut backup, parent) {
                Ok((copy_path, copy)) => {
                    drop(copy);
                    format!(
                        "original bytes copied to '{}'; neither that path nor the earlier copy at '{}' is protected from other writers in this folder, so check the contents before relying on either",
                        copy_path.display(),
                        backup_path.display()
                    )
                }
                Err(copy_error) => format!(
                    "could not save a new recovery copy ({copy_error}); the earlier copy at '{}' was not verified and may not hold the original bytes",
                    backup_path.display()
                ),
            };
            return Err(StorageError::Io(format!(
                "in-place write failed ({write_err}); restore failed ({restore_err}); {preserved}"
            )));
        }
        // Close the handle before deleting: Windows cannot remove an open file.
        drop(backup);
        let _ = fs::remove_file(&backup_path);
        return Err(write_err);
    }

    drop(backup);
    let _ = fs::remove_file(&backup_path);
    #[cfg(unix)]
    sync_parent_dir(parent);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::atomic_write;
    use crate::{existing_destination, read_file, set_fail_point};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("loom-storage-inplace-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hardlinked_write_failure_after_truncation_restores_original_bytes() {
        let dir = temp_dir("restore");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&a, b"original-bytes").unwrap();
        fs::hard_link(&a, &b).unwrap();
        let existing = existing_destination(&a, &a).unwrap().unwrap();

        let err = write_in_place_with_writer(&a, &dir, b"new-bytes", &existing, |file, _| {
            file.write_all(b"part")?;
            Err(StorageError::Io("simulated EFBIG".into()))
        })
        .unwrap_err();
        assert!(err.to_string().contains("simulated EFBIG"));
        assert_eq!(read_file(&a).unwrap(), b"original-bytes");
        assert_eq!(read_file(&b).unwrap(), b"original-bytes");

        set_fail_point(Some(FailPoint::BeforeSync));
        let err = write_in_place(&a, &dir, b"new-bytes", &existing).unwrap_err();
        set_fail_point(None);
        assert!(matches!(err, StorageError::InjectedFailure("BeforeSync")));
        assert_eq!(read_file(&a).unwrap(), b"original-bytes");
        assert_eq!(read_file(&b).unwrap(), b"original-bytes");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn hardlinked_write_preserves_mode_bits_and_rejects_symlink_swap() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("mode-symlink");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&a, b"old").unwrap();
        fs::set_permissions(&a, fs::Permissions::from_mode(0o640)).unwrap();
        fs::hard_link(&a, &b).unwrap();

        atomic_write(&a, b"new").unwrap();
        let mode = fs::metadata(&a).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);

        let existing = existing_destination(&a, &a).unwrap().unwrap();
        let target = dir.join("secret.txt");
        fs::write(&target, b"keep-secret").unwrap();
        fs::remove_file(&a).unwrap();
        std::os::unix::fs::symlink(&target, &a).unwrap();

        let err = write_in_place(&a, &dir, b"overwrite", &existing).unwrap_err();
        assert!(matches!(err, StorageError::UnsafePath(_)), "{err}");
        assert_eq!(read_file(&target).unwrap(), b"keep-secret");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn failed_restore_names_a_new_verified_copy_not_the_backup_path() {
        let dir = temp_dir("restore-failed-copy");
        let target = dir.join("doc.txt");
        fs::write(&target, b"original-bytes").unwrap();
        let existing = existing_destination(&target, &target).unwrap().unwrap();

        let result =
            write_in_place_with_writer(&target, &dir, b"new-bytes", &existing, |_file, _bytes| {
                // Replace the recovery copy at its path after it was verified,
                // then make the restore fail.
                let backup = fs::read_dir(&dir)
                    .unwrap()
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .find(|path| {
                        path.file_name()
                            .is_some_and(|name| name.to_string_lossy().starts_with(".loom-backup-"))
                    })
                    .expect("recovery copy exists before the writer runs");
                fs::remove_file(&backup).unwrap();
                fs::write(&backup, b"ATTACKER-BYTES").unwrap();
                set_fail_point(Some(FailPoint::RestoreFromBackup));
                Err(StorageError::Io("injected write failure".to_string()))
            });
        set_fail_point(None);

        let message = result.unwrap_err().to_string();
        assert!(message.contains("injected write failure"), "{message}");
        assert!(message.contains("restore failed"), "{message}");
        // Neither path may be presented as trustworthy.
        assert!(
            message.contains("check the contents before relying"),
            "{message}"
        );
        assert!(!message.contains("verified"), "{message}");
        // The copy the message names must hold the original bytes.
        let saved: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".loom-backup-"))
                    && fs::read(path)
                        .map(|bytes| bytes == b"original-bytes")
                        .unwrap_or(false)
            })
            .collect();
        assert_eq!(saved.len(), 1, "exactly one verified copy: {saved:?}");
        let saved_name = saved[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            message.contains(&saved_name),
            "message must name the copy: {message}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn restore_uses_the_verified_backup_handle_not_the_backup_path() {
        let dir = temp_dir("restore-handle");
        let target = dir.join("doc.txt");
        fs::write(&target, b"original-bytes").unwrap();
        let existing = existing_destination(&target, &target).unwrap().unwrap();

        let result =
            write_in_place_with_writer(&target, &dir, b"new-bytes", &existing, |_file, _bytes| {
                // After the recovery copy is verified, swap the file at its
                // path for attacker content. A restore that reopens the path
                // would copy the attacker bytes back into the destination.
                let backup = fs::read_dir(&dir)
                    .unwrap()
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .find(|path| {
                        path.file_name()
                            .is_some_and(|name| name.to_string_lossy().starts_with(".loom-backup-"))
                    })
                    .expect("recovery copy exists before the writer runs");
                let evil = dir.join("evil-staging");
                fs::write(&evil, b"ATTACKER-BYTES").unwrap();
                fs::rename(&evil, &backup).unwrap();
                Err(StorageError::Io("injected write failure".to_string()))
            });

        assert!(result.is_err());
        assert_eq!(read_file(&target).unwrap(), b"original-bytes");
        let _ = fs::remove_dir_all(&dir);
    }
}
