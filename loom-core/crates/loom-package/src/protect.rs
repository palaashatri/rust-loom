//! Password protection for Loom and OOXML packages: ECMA-376 agile
//! encryption (MS-OFFCRYPTO), the container Office and LibreOffice open.
//!
//! The ciphers and key derivation are the crates' own (`office-crypto` reads,
//! `ms-offcrypto-writer` writes); nothing is implemented here. The same
//! container wraps `.docx` and Loom's native packages. Passwords are never
//! stored or logged, and no error carries one.
//!
//! shortcut: the reader does not check the container's HMAC, so tampering is
//! only caught by the package's own checksums. Verify it here if a reader
//! crate offers it.

use std::io::{Cursor, Write};

/// Why a protected package could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectError {
    /// The password is wrong, or the file is too damaged to tell apart.
    WrongPassword,
    /// An encryption scheme this build cannot read, or a malformed container.
    Unsupported,
}

impl std::fmt::Display for ProtectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::WrongPassword => "The password is not correct",
            Self::Unsupported => "This file's encryption is damaged or not supported",
        })
    }
}

impl std::error::Error for ProtectError {}

/// Whether `bytes` is an encrypted OOXML-style container.
pub fn is_encrypted(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0])
        && cfb::CompoundFile::open(Cursor::new(bytes))
            .is_ok_and(|file| file.exists("/EncryptionInfo"))
}

/// Real `EncryptionInfo` streams are a few kilobytes; the XML inside is parsed
/// by `office-crypto`, whose XML dependency is not patched to a fixed release.
const MAX_ENCRYPTION_INFO_BYTES: u64 = 64 * 1024;

/// A real encrypted package holds about ten directory entries.
const MAX_ENTRIES: usize = 256;

/// `office-crypto` recurses once per sibling entry, so a long chain overflows
/// the stack, which `catch_unwind` cannot catch.
fn few_entries(bytes: &[u8]) -> bool {
    cfb::CompoundFile::open(Cursor::new(bytes))
        .is_ok_and(|file| file.walk().nth(MAX_ENTRIES).is_none())
}

/// `office-crypto` checks the attributes of every element it reads, and that
/// check is quadratic in an element's attribute count, so an oversized stream
/// could stall the password prompt.
///
/// Whether every `EncryptionInfo` entry, at any depth and under any letter
/// case, is within the cap. office-crypto selects its stream by lowercased
/// name, and this walks every entry with that name, so whichever one it
/// reads is covered.
fn encryption_info_within_cap(bytes: &[u8]) -> bool {
    cfb::CompoundFile::open(Cursor::new(bytes)).is_ok_and(|file| {
        file.walk().all(|entry| {
            !(entry.is_stream()
                && entry.name().to_lowercase() == "encryptioninfo"
                && entry.len() > MAX_ENCRYPTION_INFO_BYTES)
        })
    })
}

/// The ZIP package inside an encrypted container.
pub fn decrypt(bytes: &[u8], password: &str) -> Result<Vec<u8>, ProtectError> {
    if !few_entries(bytes) || !encryption_info_within_cap(bytes) {
        return Err(ProtectError::Unsupported);
    }
    let owned = bytes.to_vec();
    // The reader parses untrusted input; a panic there is a bad file, not a crash.
    let plain = std::panic::catch_unwind(|| office_crypto::decrypt_from_bytes(owned, password))
        .map_err(|_| ProtectError::Unsupported)?
        .map_err(|_| ProtectError::Unsupported)?;
    // An empty archive holds only the end-of-central-directory record.
    if plain.starts_with(b"PK\x03\x04") || plain.starts_with(b"PK\x05\x06") {
        Ok(plain)
    } else {
        Err(ProtectError::WrongPassword)
    }
}

/// Wraps the ZIP `package` in an AES-256 / SHA-512 agile-encrypted container.
pub fn encrypt(package: &[u8], password: &str) -> std::io::Result<Vec<u8>> {
    if password.is_empty() {
        return Err(std::io::Error::other("a password cannot be empty"));
    }
    let mut out = Cursor::new(Vec::new());
    let mut writer =
        ms_offcrypto_writer::Ecma376AgileWriter::create(&mut rand::rng(), password, &mut out)?;
    writer.write_all(package)?;
    writer.into_inner()?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_refusal_of_wrong_password_and_damage() {
        let mut archive = crate::PackageArchive::new();
        archive
            .add("a.txt", "secret text ".repeat(900).into_bytes())
            .expect("add");
        let package = archive.to_bytes().expect("zip");
        let sealed = encrypt(&package, "pässword").expect("encrypt");
        assert!(is_encrypted(&sealed) && !is_encrypted(&package));
        assert!(!sealed.windows(11).any(|window| window == b"secret text"));
        assert_eq!(decrypt(&sealed, "pässword").expect("decrypt"), package);
        assert_eq!(
            decrypt(&sealed, "password"),
            Err(ProtectError::WrongPassword)
        );
        assert!(decrypt(&sealed[..sealed.len() / 2], "pässword").is_err());
        assert!(decrypt(b"not a container", "x").is_err());
        assert!(encrypt(&package, "").is_err());
    }

    #[test]
    fn empty_archive_round_trips_with_the_right_password() {
        let package = crate::PackageArchive::new().to_bytes().expect("zip");
        let sealed = encrypt(&package, "pässword").expect("encrypt");
        assert_eq!(decrypt(&sealed, "pässword").expect("decrypt"), package);
        assert_eq!(
            decrypt(&sealed, "password"),
            Err(ProtectError::WrongPassword)
        );
    }

    /// Rebuilds `sealed` with `extra` appended to its `/EncryptionInfo` and a
    /// further stream at `extra_path` when one is given.
    fn rebuild_container(
        sealed: &[u8],
        extra_info: usize,
        extra_path: Option<(&str, usize)>,
    ) -> Vec<u8> {
        let mut source = cfb::CompoundFile::open(Cursor::new(sealed)).expect("open");
        let mut info = Vec::new();
        std::io::Read::read_to_end(
            &mut source.open_stream("/EncryptionInfo").expect("info"),
            &mut info,
        )
        .expect("read");
        let mut package = Vec::new();
        std::io::Read::read_to_end(
            &mut source.open_stream("/EncryptedPackage").expect("package"),
            &mut package,
        )
        .expect("read");
        info.resize(info.len() + extra_info, b' ');
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create");
        file.create_stream("/EncryptionInfo")
            .expect("stream")
            .write_all(&info)
            .expect("write");
        file.create_stream("/EncryptedPackage")
            .expect("stream")
            .write_all(&package)
            .expect("write");
        if let Some((path, len)) = extra_path {
            file.create_storage("/Sub").ok();
            file.create_stream(path)
                .expect("stream")
                .write_all(&vec![b' '; len])
                .expect("write");
        }
        file.flush().expect("flush");
        file.into_inner().into_inner()
    }

    /// Before the size gate, a padded but otherwise valid container still
    /// decrypts; the gate must refuse it before the XML reader sees it.
    #[test]
    fn oversized_encryption_info_is_refused_before_parsing() {
        let mut archive = crate::PackageArchive::new();
        archive.add("a.txt", b"hello".to_vec()).expect("add");
        let package = archive.to_bytes().expect("zip");
        let sealed = encrypt(&package, "pässword").expect("encrypt");
        assert_eq!(decrypt(&sealed, "pässword").expect("baseline"), package);
        let padded = rebuild_container(&sealed, MAX_ENCRYPTION_INFO_BYTES as usize, None);
        assert_eq!(decrypt(&padded, "pässword"), Err(ProtectError::Unsupported));
    }

    /// A same-named stream below the root, which the cap must also cover.
    #[test]
    fn oversized_nested_encryption_info_name_is_refused() {
        let mut archive = crate::PackageArchive::new();
        archive.add("a.txt", b"hello".to_vec()).expect("add");
        let package = archive.to_bytes().expect("zip");
        let sealed = encrypt(&package, "pässword").expect("encrypt");
        let nested = rebuild_container(
            &sealed,
            0,
            Some((
                "/Sub/encryptioninfo",
                MAX_ENCRYPTION_INFO_BYTES as usize + 1,
            )),
        );
        assert_eq!(decrypt(&nested, "pässword"), Err(ProtectError::Unsupported));
    }

    /// Without the entry cap this aborts the test process with a stack
    /// overflow: the reader recurses once per sibling.
    #[test]
    fn refuses_a_container_with_a_long_sibling_chain() {
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create");
        for index in 0..5_000 {
            file.create_stream(format!("/s{index:05}")).expect("stream");
        }
        file.create_stream("/EncryptionInfo").expect("stream");
        file.flush().expect("flush");
        let bytes = file.into_inner().into_inner();
        assert!(is_encrypted(&bytes));
        assert_eq!(decrypt(&bytes, "x"), Err(ProtectError::Unsupported));
    }

    /// A huge `EncryptionInfo` stream is refused before the parser sees it.
    #[test]
    fn refuses_an_oversized_encryption_info_stream() {
        use std::io::Write;
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create");
        let mut stream = file.create_stream("/EncryptionInfo").expect("stream");
        let oversized = vec![b' '; (MAX_ENCRYPTION_INFO_BYTES as usize) + 1];
        stream.write_all(&oversized).expect("write");
        drop(stream);
        file.flush().expect("flush");
        let bytes = file.into_inner().into_inner();
        assert!(is_encrypted(&bytes));
        assert_eq!(decrypt(&bytes, "x"), Err(ProtectError::Unsupported));
        assert!(!encryption_info_within_cap(&bytes));
    }
}
