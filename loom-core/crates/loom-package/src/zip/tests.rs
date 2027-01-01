use super::*;
use crate::manifest::{Manifest, ManifestEntry, MimeType, PackageKind, SchemaVersion};

#[test]
fn crc32_known_vector() {
    let crc = Crc32::new();
    assert_eq!(crc.checksum(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc.checksum(b""), 0);
}

#[test]
fn sha256_known_vector() {
    let h = sha256(b"abc");
    assert_eq!(
        hex(&h),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let h = sha256(b"");
    assert_eq!(
        hex(&h),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn normalize_paths() {
    assert_eq!(normalize_path("a/b/c").unwrap(), "a/b/c");
    assert_eq!(normalize_path("a/./b").unwrap(), "a/b");
    assert_eq!(normalize_path("a/../b").unwrap(), "b");
    assert!(normalize_path("../a").is_err());
    assert!(normalize_path("/a").is_err());
    assert!(normalize_path("a\\b").is_err());
    assert!(normalize_path("a\0b").is_err());
    assert!(normalize_path("").is_err());
}

#[test]
fn round_trip() {
    let mut a = PackageArchive::new();
    a.add("content/document.json", br#"{"x":1}"#.to_vec())
        .unwrap();
    a.add("previews/thumb.png", vec![0u8; 64]).unwrap();
    let bytes = a.to_bytes().unwrap();
    let b = PackageArchive::from_bytes(&bytes).unwrap();
    assert_eq!(
        b.paths(),
        vec!["content/document.json", "previews/thumb.png"]
    );
    assert_eq!(b.get("content/document.json").unwrap(), br#"{"x":1}"#);
    assert_eq!(b.len(), 2);
}

#[test]
fn reads_deflated_entries() {
    let bytes = include_bytes!("../../tests/fixtures/deflated-entry.zip");
    let archive = PackageArchive::from_bytes(bytes).expect("read deflated entry");

    assert_eq!(
        archive.get("xl/workbook.xml"),
        Some(&b"<?xml version=\"1.0\"?><sheet>standard deflate and descriptor checks</sheet>"[..])
    );
}

#[test]
fn reads_deflated_entries_with_data_descriptors() {
    let bytes = include_bytes!("../../tests/fixtures/deflated-descriptor-entry.zip");
    let archive = PackageArchive::from_bytes(bytes).expect("read deflated entry with descriptor");

    assert_eq!(
        archive.get("xl/workbook.xml"),
        Some(&b"<?xml version=\"1.0\"?><sheet>standard deflate and descriptor checks</sheet>"[..])
    );
}

#[test]
fn reads_deflated_entries_with_unsigned_data_descriptors() {
    let mut bytes = include_bytes!("../../tests/fixtures/deflated-descriptor-entry.zip").to_vec();
    let descriptor_signature = bytes
        .windows(4)
        .rposition(|window| window == [0x50, 0x4b, 0x07, 0x08])
        .expect("descriptor signature");
    let eocd = bytes
        .windows(4)
        .rposition(|window| window == [0x50, 0x4b, 0x05, 0x06])
        .expect("end of central directory");
    let central_directory_offset =
        u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap());

    bytes.drain(descriptor_signature..descriptor_signature + 4);
    let eocd = eocd - 4;
    bytes[eocd + 16..eocd + 20].copy_from_slice(&(central_directory_offset - 4).to_le_bytes());

    let archive = PackageArchive::from_bytes(&bytes).expect("read unsigned descriptor");
    assert!(archive.get("xl/workbook.xml").is_some());
}

#[test]
fn deflated_entries_respect_uncompressed_size_limits() {
    let bytes = include_bytes!("../../tests/fixtures/deflated-entry.zip");
    let limits = ArchiveLimits {
        max_entry_size: 8,
        ..ArchiveLimits::default()
    };

    assert!(matches!(
        PackageArchive::from_bytes_with_limits(bytes, limits),
        Err(ArchiveError::EntryTooLarge(path, size))
            if path == "xl/workbook.xml" && size > 8
    ));
}

#[test]
fn deflated_entries_respect_total_uncompressed_size_limit() {
    let bytes = include_bytes!("../../tests/fixtures/deflated-entry.zip");
    let limits = ArchiveLimits {
        max_total_size: 8,
        ..ArchiveLimits::default()
    };

    assert!(matches!(
        PackageArchive::from_bytes_with_limits(bytes, limits),
        Err(ArchiveError::TotalTooLarge(size)) if size > 8
    ));
}

#[test]
fn verifies_crc_after_inflating_deflated_entries() {
    let mut bytes = include_bytes!("../../tests/fixtures/deflated-entry.zip").to_vec();
    let central_header = bytes
        .windows(4)
        .position(|window| window == [0x50, 0x4b, 0x01, 0x02])
        .expect("central directory header");
    bytes[14] ^= 0x80;
    bytes[central_header + 16] ^= 0x80;

    assert!(matches!(
        PackageArchive::from_bytes(&bytes),
        Err(ArchiveError::ChecksumMismatch(path)) if path == "xl/workbook.xml"
    ));
}

#[test]
fn rejects_a_corrupt_data_descriptor() {
    let mut bytes = include_bytes!("../../tests/fixtures/deflated-descriptor-entry.zip").to_vec();
    let signature = bytes
        .windows(4)
        .rposition(|window| window == [0x50, 0x4b, 0x07, 0x08])
        .expect("descriptor signature");
    bytes[signature + 4] ^= 0x80;

    assert!(matches!(
        PackageArchive::from_bytes(&bytes),
        Err(ArchiveError::Corrupt(message)) if message == "invalid ZIP data descriptor"
    ));
}

#[test]
fn detects_corruption() {
    let mut a = PackageArchive::new();
    a.add("content/x", b"hello".to_vec()).unwrap();
    let mut bytes = a.to_bytes().unwrap();
    // Flip a bit in the content.
    let content_pos = bytes.iter().position(|&b| b == b'h').unwrap();
    bytes[content_pos] ^= 0xFF;
    assert!(PackageArchive::from_bytes(&bytes).is_err());
}

#[test]
fn duplicate_rejected() {
    let mut a = PackageArchive::new();
    a.add("a", vec![1]).unwrap();
    assert!(a.add("a", vec![2]).is_err());
    assert!(a.add("./a", vec![3]).is_err()); // normalizes to a
}

#[test]
fn too_many_entries() {
    let mut a = PackageArchive::with_limits(ArchiveLimits {
        max_entries: 2,
        ..Default::default()
    });
    a.add("a", vec![1]).unwrap();
    a.add("b", vec![2]).unwrap();
    assert!(a.add("c", vec![3]).is_err());
}

#[test]
fn entry_too_large() {
    let mut a = PackageArchive::with_limits(ArchiveLimits {
        max_entry_size: 4,
        ..Default::default()
    });
    assert!(a.add("big", vec![0; 8]).is_err());
}

#[test]
fn validates_against_manifest() {
    let mut a = PackageArchive::new();
    let content = b"doc-body".to_vec();
    a.add("content/document.json", content.clone()).unwrap();
    let manifest = Manifest {
        schema: SchemaVersion::CURRENT,
        kind: PackageKind::Writer,
        id: "doc-1".into(),
        title: "T".into(),
        app_version: "0.1.0".into(),
        entries: vec![ManifestEntry {
            path: "content/document.json".into(),
            mime: MimeType::parse("application/json").unwrap(),
            size: content.len() as u64,
            sha256: Checksum::from_bytes(sha256(&content)),
        }],
    };
    a.validate_manifest(&manifest).unwrap();
}

#[test]
fn manifest_mismatch_detected() {
    let mut a = PackageArchive::new();
    let content = b"doc-body".to_vec();
    a.add("content/document.json", content.clone()).unwrap();
    let manifest = Manifest {
        schema: SchemaVersion::CURRENT,
        kind: PackageKind::Writer,
        id: "doc-1".into(),
        title: "T".into(),
        app_version: "0.1.0".into(),
        entries: vec![ManifestEntry {
            path: "content/document.json".into(),
            mime: MimeType::parse("application/json").unwrap(),
            size: content.len() as u64,
            // Wrong checksum.
            sha256: Checksum::from_bytes([0u8; 32]),
        }],
    };
    assert!(a.validate_manifest(&manifest).is_err());
}

#[test]
fn hostile_inputs_never_panic_and_fail_bounded() {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    let mut valid = PackageArchive::new();
    valid
        .add("content/document.json", br#"{"x":1}"#.to_vec())
        .unwrap();
    valid.add("previews/thumb.png", vec![0xAB; 256]).unwrap();
    let valid_bytes = valid.to_bytes().unwrap();

    // Deterministic pseudo-random source (xorshift64) so the corpus is
    // stable across runs and machines.
    let mut state = 0xBADC_0FEE_0A11_0001u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    };
    let random: Vec<u8> = (0..512).map(|_| next()).collect();

    let mut oversized_cd_size = valid_bytes.clone();
    oversized_cd_size[12..16].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    oversized_cd_size[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());

    let mut entry_explosion = valid_bytes.clone();
    entry_explosion[8..10].copy_from_slice(&0xFFFFu16.to_le_bytes());
    entry_explosion[10..12].copy_from_slice(&0xFFFFu16.to_le_bytes());

    let must_fail: Vec<(&str, Vec<u8>)> = vec![
            ("empty", Vec::new()),
            ("single-zero", vec![0]),
            ("libc-trailer", b"not a zip at all".to_vec()),
            (
                "eocd-garbage",
                b"PK\x05\x06\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff"
                    .to_vec(),
            ),
            ("oversized-cd-size", oversized_cd_size),
            ("entry-explosion-claim", entry_explosion),
        ];
    for (name, bytes) in must_fail {
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            PackageArchive::from_bytes_with_limits(&bytes, ArchiveLimits::default())
        }))
        .expect("outcome");
        assert!(
            outcome.is_err(),
            "case {name} must fail bounded (got Ok with {} entries)",
            outcome.map(|archive| archive.len()).unwrap_or(0)
        );
    }

    // Truncations of a valid archive at several boundaries.
    for cut in [0usize, 3, 7, valid_bytes.len() / 2, valid_bytes.len() - 1] {
        let mut truncated = valid_bytes.clone();
        truncated.truncate(cut);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            PackageArchive::from_bytes_with_limits(&truncated, ArchiveLimits::default())
        }))
        .expect("outcome");
        assert!(
            outcome.is_err(),
            "truncated archive (cut {cut}) must fail bounded"
        );
    }

    // Arbitrary bytes: must never panic; may fail or (astronomically
    // rarely) parse as a tiny archive, which is still acceptable. Note
    // the outer result is the one that records a caught panic.
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        PackageArchive::from_bytes_with_limits(&random, ArchiveLimits::default())
    }));
    assert!(
        outcome.is_ok(),
        "random bytes caused a panic: {:?}",
        outcome.err().map(|payload| format!("{payload:?}"))
    );

    // Control: the valid archive still round-trips through the same path.
    let reparsed = PackageArchive::from_bytes_with_limits(&valid_bytes, ArchiveLimits::default())
        .expect("valid archive must parse");
    assert_eq!(
        reparsed.get("content/document.json").unwrap(),
        br#"{"x":1}"#
    );
    assert_eq!(reparsed.len(), 2);
}

/// Deterministic SplitMix64 byte generator for bounded fuzz inputs.
fn fuzz_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) & 0xFF) as u8
        })
        .collect()
}

#[test]
fn from_bytes_never_panics_on_arbitrary_input() {
    // Bounded deterministic fuzz: garbage, zip-like magic prefixes, and structured
    // near-archives must never panic — only return errors or parse cleanly.
    for seed in [1u64, 0xDEAD_BEEF, 0x1234_5678_9ABC_DEF0] {
        let bytes = fuzz_bytes(seed, 4096);
        let _ = PackageArchive::from_bytes(&bytes);
    }
    // Zip magic with garbage payload.
    let mut magic = b"PK\x03\x04".to_vec();
    magic.extend_from_slice(&fuzz_bytes(42, 512));
    let _ = PackageArchive::from_bytes(&magic);
    // Empty and single-byte inputs.
    let _ = PackageArchive::from_bytes(&[]);
    let _ = PackageArchive::from_bytes(&[0x50]);
}

#[test]
fn truncated_archives_never_parse_as_half_valid() {
    let mut archive = PackageArchive::new();
    archive.add("a.txt", b"alpha content".to_vec()).unwrap();
    archive.add("b.txt", vec![7u8; 4096]).unwrap();
    let valid = archive.to_bytes().unwrap();

    // Every strict prefix of a saved archive either fails to parse or parses to the
    // identical full entry set. A half-written file can never load as a partial one.
    for cut in 0..valid.len() {
        if let Ok(parsed) = PackageArchive::from_bytes(&valid[..cut]) {
            let mut expected_paths = archive.paths();
            let mut parsed_paths = parsed.paths();
            expected_paths.sort_unstable();
            parsed_paths.sort_unstable();
            assert_eq!(
                parsed_paths, expected_paths,
                "prefix length {cut} parsed as a smaller archive"
            );
            for path in expected_paths {
                assert_eq!(
                    parsed.get(path),
                    archive.get(path),
                    "path {path} at cut {cut}"
                );
            }
        }
    }

    // Single-byte corruptions anywhere never yield different valid content silently:
    // they either fail the CRC check or are detected as invalid archives.
    for flip in [0usize, valid.len() / 2, valid.len() - 1] {
        let mut damaged = valid.clone();
        damaged[flip] ^= 0xFF;
        if let Ok(parsed) = PackageArchive::from_bytes(&damaged) {
            for path in archive.paths() {
                assert_eq!(
                    parsed.get(path),
                    archive.get(path),
                    "corruption at {flip} changed {path}"
                );
            }
        }
    }
}

#[test]
fn markup_entries_respect_their_own_declared_size_limit() {
    let mut archive = PackageArchive::new();
    archive
        .add("ppt/slides/slide1.xml", vec![b' '; 64])
        .expect("slide part");
    archive
        .add("ppt/slides/_rels/slide1.xml.rels", vec![b' '; 64])
        .expect("slide rels");
    let bytes = archive.to_bytes().expect("archive bytes");
    let limits = ArchiveLimits {
        max_markup_entry_size: 16,
        ..ArchiveLimits::default()
    };

    // Rejected from the central directory's declared size, before any part
    // is inflated: a markup part cannot cost more memory than its cap.
    assert!(matches!(
        PackageArchive::from_bytes_with_limits(&bytes, limits),
        Err(ArchiveError::EntryTooLarge(path, 64))
            if path.ends_with(".xml") || path.ends_with(".rels")
    ));
}

#[test]
fn markup_limit_leaves_other_entries_alone() {
    let mut archive = PackageArchive::new();
    archive
        .add("ppt/media/image1.png", vec![7u8; 64])
        .expect("media part");
    let bytes = archive.to_bytes().expect("archive bytes");
    let limits = ArchiveLimits {
        max_markup_entry_size: 16,
        ..ArchiveLimits::default()
    };

    let reopened = PackageArchive::from_bytes_with_limits(&bytes, limits)
        .expect("media is not markup and keeps the general limit");
    assert_eq!(reopened.get("ppt/media/image1.png"), Some(&[7u8; 64][..]));
}
