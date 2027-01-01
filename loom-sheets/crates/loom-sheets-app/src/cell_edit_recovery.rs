//! Versioned Sheets cell-edit recovery layered on complete workbook packages.

use fs2::FileExt;
use loom_production::snapshot::application_state_directory;
use loom_production::{
    lock_recovery_directory, CheckpointMetadata, JournalRecord, ProductionError,
    RecoveryDirectoryLock, RecoveryInspectionCursor, RecoveryJournal,
};
use loom_sheets_core::{CellRef, Sheet};
use serde::de::{Error as DeError, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::workbook_worker::lock_recovery;

const VERSIONED_DIRECTORY_SUFFIX: &str = ".sheets-recovery-v1";
const VERSIONED_SCHEMA_PREFIX: &str = "loom.sheets.recovery/1";
pub(super) const RECORD_VERSION: u32 = 1;
const JOURNAL_FILE: &str = "operations.jsonl";
const CHECKPOINT_FILE: &str = "checkpoint.bin";
const CHECKPOINT_METADATA_FILE: &str = "checkpoint.json";
const GENERATION_PREFIX: &str = "checkpoint-generation-";
const GENERATION_PAYLOAD_SUFFIX: &str = ".bin";
const GENERATION_METADATA_SUFFIX: &str = ".json";
#[cfg(windows)]
const COMMIT_PREFIX: &str = "checkpoint-commit-";
#[cfg(windows)]
const COMMIT_SUFFIX: &str = ".json";
const WRITER_LOCK_FILE: &str = ".sheets-writer.lock";
const LEGACY_PACKAGE_BYTE_LIMIT: usize =
    super::recovery_policy::MAX_RECOVERY_PACKAGE_BYTES as usize;
const LEGACY_PACKAGE_LIMIT_ERROR_MARKER: &str = "loom-legacy-package-limit";
const MAX_BATCH_PAYLOAD_BYTES: usize = super::recovery_policy::MAX_JOURNAL_RECORD_BYTES as usize;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecoveryIdentity {
    pub(super) session_id: String,
    pub(super) workbook_id: String,
    pub(super) baseline_id: String,
    /// The file this workbook saves to, or `None` while it is untitled.
    pub(super) source: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CellAssignment {
    pub(super) sheet: usize,
    pub(super) row: u32,
    pub(super) col: u32,
    pub(super) raw: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CellEditBatch {
    pub(super) format_version: u32,
    pub(super) session_id: String,
    pub(super) workbook_id: String,
    pub(super) baseline_id: String,
    pub(super) predecessor_sequence: u64,
    pub(super) active_sheet: usize,
    pub(super) edits: Vec<CellAssignment>,
}

#[derive(Debug)]
pub(super) struct BoundedLegacyPackage<const MAX_BYTES: usize>(Vec<u8>);

impl<'de, const MAX_BYTES: usize> Deserialize<'de> for BoundedLegacyPackage<MAX_BYTES> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PackageVisitor<const MAX_BYTES: usize>;

        impl<'de, const MAX_BYTES: usize> Visitor<'de> for PackageVisitor<MAX_BYTES> {
            type Value = BoundedLegacyPackage<MAX_BYTES>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(formatter, "a byte array no longer than {MAX_BYTES} bytes")
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let initial_capacity = sequence.size_hint().unwrap_or(0).min(64 * 1024);
                let mut bytes = Vec::with_capacity(initial_capacity.min(MAX_BYTES));
                while let Some(byte) = sequence.next_element::<u8>()? {
                    if bytes.len() >= MAX_BYTES {
                        return Err(A::Error::custom(format!(
                            "{LEGACY_PACKAGE_LIMIT_ERROR_MARKER}: legacy package exceeds its {MAX_BYTES} byte limit"
                        )));
                    }
                    bytes.push(byte);
                }
                Ok(BoundedLegacyPackage(bytes))
            }
        }

        deserializer.deserialize_seq(PackageVisitor::<MAX_BYTES>)
    }
}

#[derive(Deserialize)]
struct LegacyJournalRecord<const MAX_BYTES: usize> {
    sequence: u64,
    operation_id: String,
    #[serde(rename = "label")]
    _label: String,
    payload: BoundedLegacyPackage<MAX_BYTES>,
    #[serde(rename = "timestamp_ms")]
    _timestamp_ms: u128,
    payload_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CheckpointIdentity {
    generation: u64,
    last_sequence: u64,
    sha256: String,
    timestamp_ms: u128,
    schema: String,
}

impl CheckpointIdentity {
    fn metadata(&self) -> CheckpointMetadata {
        CheckpointMetadata {
            last_sequence: self.last_sequence,
            sha256: self.sha256.clone(),
            timestamp_ms: self.timestamp_ms,
            schema: self.schema.clone(),
        }
    }
}

/// Outcome of appending one cell-edit batch to the recovery journal without
/// taking a checkpoint. Lets the submit path journal an edit while the
/// calculation worker is busy evaluating; the worker takes any checkpoint a
/// `NeedsCheckpoint` outcome (or a due cadence) calls for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BatchAppend {
    Appended {
        sequence: u64,
        cadence_due: bool,
    },
    /// The batch could not be appended (oversized payload or a journal or
    /// capacity limit refusal); a complete checkpoint covering the edit is
    /// required instead.
    NeedsCheckpoint,
    /// No baseline checkpoint exists yet; nothing may be journaled.
    NoBaseline,
    /// Recording is latched off by an earlier failure (or failed just now).
    Failed(String),
}

/// The durable writer and the replayed startup payload for one Sheets session.
pub(crate) struct CellEditRecovery {
    journal: RecoveryJournal,
    legacy_directory: PathBuf,
    pending_legacy_migration: Option<super::legacy_migration::LegacyManifest>,
    identity: Option<RecoveryIdentity>,
    last_sequence: u64,
    failed: Option<String>,
    crash_loop_quarantined: bool,
    cadence: super::recovery_policy::CheckpointCadence,
    #[cfg(test)]
    migration_limits_override: Option<(u64, u64, u64)>,
    #[cfg(test)]
    recovery_limits_override: Option<super::recovery_policy::RecoveryLimits>,
    _writer_lock: File,
    _legacy_lock: RecoveryDirectoryLock,
}

impl CellEditRecovery {
    pub(crate) fn open(application_id: &str) -> Result<(Self, Option<Vec<u8>>), String> {
        let directory =
            application_state_directory(application_id).map_err(|error| error.to_string())?;
        Self::open_at(&directory)
    }

    pub(crate) fn open_at(
        legacy_directory: impl AsRef<Path>,
    ) -> Result<(Self, Option<Vec<u8>>), String> {
        let legacy_directory = legacy_directory.as_ref();
        let versioned_directory = versioned_directory_for(legacy_directory)?;
        super::recovery_policy::validate_recovery_roots(legacy_directory, &versioned_directory)?;
        fs::create_dir_all(&versioned_directory)
            .map_err(|error| format!("create Sheets recovery directory: {error}"))?;
        let writer_lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(versioned_directory.join(WRITER_LOCK_FILE))
            .map_err(|error| format!("open Sheets recovery writer lock: {error}"))?;
        FileExt::try_lock_exclusive(&writer_lock).map_err(|error| {
            // Windows reports a held byte-range lock as a lock violation, not
            // `WouldBlock`, so compare with the platform's own contention error.
            if error.kind() == io::ErrorKind::WouldBlock
                || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
            {
                "Sheets recovery already has an active writer".to_string()
            } else {
                format!("lock Sheets recovery writer: {error}")
            }
        })?;

        let legacy_lock = lock_recovery_directory(legacy_directory)
            .map_err(|error| format!("lock legacy Sheets recovery directory: {error}"))?;
        let versioned_lock = lock_recovery_directory(&versioned_directory)
            .map_err(|error| format!("lock versioned Sheets recovery directory: {error}"))?;
        super::recovery_policy::preflight_existing_storage(
            &versioned_directory,
            legacy_directory,
            super::recovery_policy::APPROVED_RECOVERY_LIMITS,
        )?;
        let current_manifest = super::legacy_migration::scan_legacy(legacy_directory)?;
        let receipt = super::legacy_migration::read_receipt(&versioned_directory)?;
        if matches!(&receipt, super::legacy_migration::OpenReceipt::None)
            && !current_manifest.is_empty()
            && super::legacy_migration::has_versioned_recovery_entries(&versioned_directory)?
        {
            // A receipt replacement can be interrupted after Windows removes
            // its old file. Without a receipt, never guess which store is newer.
            return Err(
                "versioned and legacy Sheets recovery both exist without a migration receipt; automatic recovery is paused because their ordering cannot be established".into(),
            );
        }
        if matches!(&receipt, super::legacy_migration::OpenReceipt::None)
            && !current_manifest.unsupported_entries().is_empty()
        {
            return Err(format!(
                "unsupported legacy Sheets recovery entries: {}",
                current_manifest.unsupported_entries().join(", ")
            ));
        }

        let inspection_limits = super::recovery_policy::inspection_limits();
        let mut cursor =
            RecoveryInspectionCursor::open_with_limits(&versioned_directory, inspection_limits)
                .map_err(|error| format!("inspect bounded Sheets recovery data: {error}"))?;
        let checkpoint_package = cursor.take_checkpoint();
        let checkpoint_metadata = cursor.checkpoint_metadata().cloned();
        let mut operations = Vec::new();
        while let Some(record) = cursor
            .next_record()
            .map_err(|error| format!("inspect Sheets recovery journal: {error}"))?
        {
            operations.push(record);
        }
        cursor
            .stats()
            .expect("inspection cursor reaches EOF after the record loop");

        let mut pending_receipt_cleanup = None;
        let pending_legacy_migration = match receipt {
            super::legacy_migration::OpenReceipt::None => current_manifest
                .has_recovery_files()
                .then_some(current_manifest.clone()),
            super::legacy_migration::OpenReceipt::Complete(receipt) => {
                super::legacy_migration::verify_complete_marker(&receipt, &current_manifest)?;
                None
            }
            super::legacy_migration::OpenReceipt::Pending(receipt) => {
                let selected_checkpoint_matches = super::legacy_migration::checkpoint_matches(
                    &receipt,
                    checkpoint_package.as_deref(),
                    checkpoint_metadata.as_ref(),
                );
                if selected_checkpoint_matches {
                    let allow_missing = super::legacy_migration::is_verified(&receipt);
                    super::legacy_migration::verify_expected_manifest(
                        super::legacy_migration::receipt_manifest(&receipt),
                        &current_manifest,
                        allow_missing,
                    )?;
                    pending_receipt_cleanup = Some(receipt);
                    None
                } else if checkpoint_package.is_some()
                    || checkpoint_metadata.is_some()
                    || super::legacy_migration::is_verified(&receipt)
                {
                    return Err(
                        "legacy migration receipt does not match the selected checkpoint".into(),
                    );
                } else {
                    super::legacy_migration::verify_expected_manifest(
                        super::legacy_migration::receipt_manifest(&receipt),
                        &current_manifest,
                        false,
                    )?;
                    Some(super::legacy_migration::receipt_manifest(&receipt).clone())
                }
            }
        };
        let (identity, last_sequence, restored_payload) =
            match (checkpoint_package.as_deref(), checkpoint_metadata.as_ref()) {
                (Some(package), Some(metadata)) => {
                    let identity = parse_checkpoint_identity(&metadata.schema)?;
                    let mut workbook = crate::workbook_io::restore_workbook_from_snapshot(package)
                        .ok_or_else(|| {
                            "Sheets recovery checkpoint package is invalid".to_string()
                        })?;
                    if workbook.sheets.is_empty() {
                        return Err("Sheets recovery checkpoint has no worksheets".to_string());
                    }
                    let mut last_sequence = metadata.last_sequence;
                    for record in operations
                        .iter()
                        .filter(|record| record.sequence > metadata.last_sequence)
                    {
                        let expected_sequence = last_sequence.checked_add(1).ok_or_else(|| {
                            "Sheets recovery sequence is exhausted at u64::MAX".to_string()
                        })?;
                        if record.sequence != expected_sequence {
                            return Err(format!(
                                "Sheets recovery sequence {} does not follow {last_sequence}",
                                record.sequence
                            ));
                        }
                        let batch = decode_batch(record)?;
                        validate_batch(&batch, &identity, last_sequence, &workbook.sheets)?;
                        apply_batch(&mut workbook.sheets, &mut workbook.active, &batch);
                        last_sequence = record.sequence;
                    }
                    let payload = crate::workbook_io::workbook_package_bytes(
                        &workbook.sheets,
                        workbook.active,
                    )?;
                    if payload.len() as u64 > super::recovery_policy::MAX_RECOVERY_PACKAGE_BYTES {
                        return Err(format!(
                            "recovered Sheets package exceeds the {} byte package limit",
                            super::recovery_policy::MAX_RECOVERY_PACKAGE_BYTES
                        ));
                    }
                    (Some(identity), last_sequence, Some(payload))
                }
                (None, None) => {
                    if !operations.is_empty() {
                        return Err(
                            "Sheets recovery edit journal has no complete baseline checkpoint"
                                .into(),
                        );
                    }
                    let legacy_payload = read_legacy_payload(legacy_directory)?;
                    if legacy_payload.as_ref().is_some_and(|payload| {
                        payload.len() as u64 > super::recovery_policy::MAX_RECOVERY_PACKAGE_BYTES
                    }) {
                        return Err(format!(
                            "legacy Sheets package exceeds the {} byte package limit",
                            super::recovery_policy::MAX_RECOVERY_PACKAGE_BYTES
                        ));
                    }
                    (None, 0, legacy_payload)
                }
                _ => {
                    return Err(
                        "Sheets recovery checkpoint payload and metadata are incomplete".into(),
                    )
                }
            };

        let journal =
            RecoveryJournal::open_from_inspection(&versioned_lock, cursor, &operations)
                .map_err(|error| format!("finalize validated Sheets recovery journal: {error}"))?;
        let mut cadence = super::recovery_policy::CheckpointCadence::default();
        if let Some(metadata) = checkpoint_metadata.as_ref() {
            // Records replayed at startup still await a covering checkpoint.
            let now = Instant::now();
            for record in operations
                .iter()
                .filter(|record| record.sequence > metadata.last_sequence)
            {
                cadence.record_durable_batch(encoded_record_bytes(record), now);
            }
        }
        if let Some(mut receipt) = pending_receipt_cleanup {
            if !super::legacy_migration::is_verified(&receipt) {
                super::legacy_migration::mark_verified(&mut receipt);
                super::legacy_migration::persist_receipt(&versioned_directory, &receipt)?;
            }
            super::legacy_migration::remove_unchanged(
                legacy_directory,
                super::legacy_migration::receipt_manifest(&receipt),
            )?;
            super::legacy_migration::mark_complete(&mut receipt);
            super::legacy_migration::persist_receipt(&versioned_directory, &receipt)?;
        }

        let crash_loop_quarantined = restored_payload.as_deref().is_some_and(|bytes| {
            crate::recovery_crash_guard::enter_replay_guard(&versioned_directory, bytes)
        });
        Ok((
            Self {
                journal,
                legacy_directory: legacy_directory.to_path_buf(),
                pending_legacy_migration,
                identity,
                last_sequence,
                failed: None,
                crash_loop_quarantined,
                cadence,
                #[cfg(test)]
                migration_limits_override: None,
                #[cfg(test)]
                recovery_limits_override: None,
                _writer_lock: writer_lock,
                _legacy_lock: legacy_lock,
            },
            restored_payload,
        ))
    }

    pub(crate) fn needs_initial_checkpoint(&self) -> bool {
        self.identity.is_none() && self.failed.is_none()
    }

    pub(crate) fn is_crash_loop_quarantined(&self) -> bool {
        self.crash_loop_quarantined
    }

    pub(crate) fn mark_recovery_eval_succeeded(&mut self) {
        self.crash_loop_quarantined = false;
        crate::recovery_crash_guard::clear_replay_guard(self.journal.directory());
    }

    /// Clear the in-memory quarantine after a user edit, but immediately
    /// re-arm the on-disk guard for the edited payload before it is
    /// evaluated, so a crash during that evaluation re-quarantines on the
    /// next launch instead of looping crash/clean alternately.
    pub(crate) fn rearm_recovery_eval(&mut self, payload: &[u8]) {
        self.crash_loop_quarantined = false;
        crate::recovery_crash_guard::arm_replay_guard(self.journal.directory(), payload);
    }

    // Exercised directly by the recovery tests; the worker itself journals
    // through `record_cells_journal_only` and checkpoints explicitly, so a
    // checkpoint never covers a submit-time record it has not applied.
    #[cfg(test)]
    pub(crate) fn record_cells(
        &mut self,
        active_sheet: usize,
        edits: impl IntoIterator<Item = (usize, CellRef, Option<String>)>,
        checkpoint_package: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        match self.append_batch_record(active_sheet, edits) {
            BatchAppend::Appended {
                cadence_due: true, ..
            } => {
                // The edit is already durable. A complete checkpoint now
                // bounds the journal, and compacts only covered records.
                self.checkpoint_current_model(checkpoint_package)
            }
            BatchAppend::Appended { .. } => Ok(()),
            BatchAppend::NeedsCheckpoint => self.checkpoint_current_model(checkpoint_package),
            BatchAppend::NoBaseline => {
                Err("Sheets recovery baseline has not been checkpointed".to_string())
            }
            BatchAppend::Failed(error) => Err(error),
        }
    }

    /// Append one batch durably without taking a checkpoint, even when the
    /// cadence is due or the journal refuses the record. The submit path has
    /// no workbook sheets to package, so it cannot checkpoint; the worker
    /// takes any checkpoint that `NeedsCheckpoint` (or a due cadence) calls
    /// for when it next processes the batch. The append itself is the same
    /// fsynced journal write `record_cells` performs.
    pub(crate) fn record_cells_journal_only(
        &mut self,
        active_sheet: usize,
        edits: impl IntoIterator<Item = (usize, CellRef, Option<String>)>,
    ) -> BatchAppend {
        self.append_batch_record(active_sheet, edits)
    }

    fn append_batch_record(
        &mut self,
        active_sheet: usize,
        edits: impl IntoIterator<Item = (usize, CellRef, Option<String>)>,
    ) -> BatchAppend {
        if let Some(error) = &self.failed {
            return BatchAppend::Failed(error.clone());
        }
        let Some(identity) = self.identity.as_ref() else {
            return BatchAppend::NoBaseline;
        };
        let mut edits = edits
            .into_iter()
            .map(|(sheet, cell, raw)| CellAssignment {
                sheet,
                row: cell.row,
                col: cell.col,
                raw,
            })
            .collect::<Vec<_>>();
        edits.sort_by_key(|edit| (edit.sheet, edit.row, edit.col));
        let mut seen = HashSet::with_capacity(edits.len());
        if edits
            .iter()
            .any(|edit| !seen.insert((edit.sheet, edit.row, edit.col)))
        {
            let message = "Sheets recovery batch contains duplicate cell assignments".to_string();
            self.failed = Some(message.clone());
            return BatchAppend::Failed(message);
        }
        let batch = CellEditBatch {
            format_version: RECORD_VERSION,
            session_id: identity.session_id.clone(),
            workbook_id: identity.workbook_id.clone(),
            baseline_id: identity.baseline_id.clone(),
            predecessor_sequence: self.last_sequence,
            active_sheet,
            edits,
        };
        let payload = match serde_json::to_vec(&batch) {
            Ok(payload) => payload,
            Err(error) => {
                return BatchAppend::Failed(format!("encode Sheets recovery edit batch: {error}"));
            }
        };
        let expected_sequence = match self.last_sequence.checked_add(1) {
            Some(sequence) => sequence,
            None => {
                return BatchAppend::Failed(
                    "Sheets recovery sequence is exhausted at u64::MAX".to_string(),
                );
            }
        };
        if payload.len() > MAX_BATCH_PAYLOAD_BYTES {
            return BatchAppend::NeedsCheckpoint;
        }
        let versioned_directory = self.journal.directory().to_path_buf();
        let legacy_directory = self.legacy_directory.clone();
        let limits = self.recovery_limits();
        match self.journal.append_bounded_with_preflight(
            format!("sheets-cell-batch-{expected_sequence}"),
            "Sheets cell edits",
            payload,
            |projection| {
                let storage = super::recovery_policy::scan_recovery_storage(
                    &versioned_directory,
                    &legacy_directory,
                )
                .map_err(ProductionError::InvalidData)?;
                let current_total = storage
                    .total_bytes()
                    .map_err(ProductionError::InvalidData)?;
                let retained_after = current_total
                    .checked_sub(projection.current_journal_bytes)
                    .and_then(|bytes| bytes.checked_add(projection.resulting_journal_bytes))
                    .and_then(|bytes| {
                        bytes.checked_add(projection.retained_directory_growth_reserve_bytes)
                    })
                    .ok_or_else(|| {
                        ProductionError::InvalidData("recovery byte count overflow".into())
                    })?;
                super::recovery_policy::preflight_checkpoint(
                    storage,
                    0,
                    retained_after,
                    projection.temporary_peak_additional_bytes,
                    limits,
                )
                .map(|_| ())
                .map_err(|error| {
                    ProductionError::InvalidData(format!("recovery capacity refusal: {error}"))
                })
            },
        ) {
            Ok(record) if record.sequence == expected_sequence => {
                self.last_sequence = record.sequence;
                let now = Instant::now();
                self.cadence
                    .record_durable_batch(encoded_record_bytes(&record), now);
                BatchAppend::Appended {
                    sequence: record.sequence,
                    cadence_due: self.cadence.is_due_at(now),
                }
            }
            Ok(record) => {
                let message = format!(
                    "Sheets recovery wrote unexpected sequence {}; expected {expected_sequence}",
                    record.sequence
                );
                self.failed = Some(message.clone());
                BatchAppend::Failed(message)
            }
            Err(error)
                if is_journal_limit_refusal(&error) || is_recovery_capacity_refusal(&error) =>
            {
                BatchAppend::NeedsCheckpoint
            }
            Err(error) => {
                let message = error.to_string();
                self.failed = Some(message.clone());
                BatchAppend::Failed(message)
            }
        }
    }

    #[cfg(test)]
    fn checkpoint_current_model(
        &mut self,
        build_package: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let package = match build_package() {
            Ok(package) => package,
            Err(error) => {
                return self.fail(format!(
                    "while preparing a complete Sheets recovery checkpoint: {error}"
                ));
            }
        };
        let source = self.current_source();
        self.checkpoint_package(package, false, source.as_deref())
    }

    /// The legacy recovery directory; the versioned store sits beside it.
    pub(crate) fn legacy_directory(&self) -> &Path {
        &self.legacy_directory
    }

    /// The file the current checkpoint belongs to, or `None` while untitled.
    pub(crate) fn current_source(&self) -> Option<PathBuf> {
        self.identity
            .as_ref()
            .and_then(|identity| identity.source.clone())
    }

    /// Write a complete checkpoint. `source` is the file the workbook saves to,
    /// so a restart can return the draft to that file. The worker checkpoints
    /// through `checkpoint_package_covered` with an explicit coverage bound.
    #[cfg(test)]
    pub(crate) fn checkpoint_package(
        &mut self,
        package: Vec<u8>,
        new_workbook: bool,
        source: Option<&Path>,
    ) -> Result<(), String> {
        let covered_sequence = self.last_sequence;
        self.checkpoint_package_covered(package, new_workbook, source, covered_sequence)
    }

    /// Write a complete checkpoint covering journal records through
    /// `covered_sequence`. Records after it stay in the journal and replay on
    /// top of this checkpoint, so a checkpoint built from a snapshot that does
    /// not yet include the newest journaled edits cannot compact their
    /// records away. The legacy-migration publication ignores the bound and
    /// covers the durable frontier, as before: it only runs before any edit
    /// can be journaled against the new baseline.
    pub(crate) fn checkpoint_package_covered(
        &mut self,
        package: Vec<u8>,
        new_workbook: bool,
        source: Option<&Path>,
        covered_sequence: u64,
    ) -> Result<(), String> {
        let limits = self.recovery_limits();
        if package.len() as u64 > limits.package_bytes {
            return self.fail(format!(
                "recovery package limit exceeded ({} > {} bytes)",
                package.len(),
                limits.package_bytes
            ));
        }
        let source = recorded_source(source);
        let identity = match &self.identity {
            Some(current) => RecoveryIdentity {
                session_id: current.session_id.clone(),
                workbook_id: if new_workbook {
                    new_identity_id()
                } else {
                    current.workbook_id.clone()
                },
                // The baseline identifies the workbook lineage, and coverage
                // is bounded by sequence: records after `covered_sequence`
                // retain this baseline and validate against the checkpoint
                // that leaves them in place. Only a new workbook rotates it.
                baseline_id: if new_workbook {
                    new_identity_id()
                } else {
                    current.baseline_id.clone()
                },
                source,
            },
            None => RecoveryIdentity {
                session_id: new_identity_id(),
                workbook_id: new_identity_id(),
                baseline_id: new_identity_id(),
                source,
            },
        };
        let schema = encode_checkpoint_identity(&identity);
        let (checkpoint, durable_sequence) = if let Some(manifest) =
            self.pending_legacy_migration.clone()
        {
            let durable_sequence = match self.journal.recover() {
                Ok(recovered) => recovered.operations.last().map_or_else(
                    || {
                        recovered
                            .checkpoint_metadata
                            .as_ref()
                            .map_or(0, |metadata| metadata.last_sequence)
                    },
                    |record| record.sequence,
                ),
                Err(error) => return self.fail(error.to_string()),
            };
            let checkpoint = match self.publish_legacy_baseline(
                &package,
                durable_sequence,
                &schema,
                manifest,
                &identity,
            ) {
                Ok(metadata) => metadata,
                Err(error) => return self.fail(error),
            };
            (checkpoint, durable_sequence)
        } else {
            let versioned_directory = self.journal.directory().to_path_buf();
            let legacy_directory = self.legacy_directory.clone();
            let outcome = match self.journal.checkpoint_and_compact_with_preflight(
                schema,
                covered_sequence,
                &package,
                |projection| {
                    let storage = super::recovery_policy::scan_recovery_storage(
                        &versioned_directory,
                        &legacy_directory,
                    )
                    .map_err(ProductionError::InvalidData)?;
                    let current_total = storage
                        .total_bytes()
                        .map_err(ProductionError::InvalidData)?;
                    let retained_after = current_total
                        .checked_sub(projection.retained_removed_bytes)
                        .and_then(|bytes| bytes.checked_add(projection.retained_added_bytes))
                        .ok_or_else(|| {
                            ProductionError::InvalidData("recovery byte count overflow".into())
                        })?;
                    super::recovery_policy::preflight_checkpoint(
                        storage,
                        projection.package_bytes,
                        retained_after,
                        projection
                            .temporary_peak_additional_bytes
                            .saturating_sub(projection.package_bytes),
                        limits,
                    )
                    .map(|_| ())
                    .map_err(|error| {
                        ProductionError::InvalidData(format!("recovery capacity refusal: {error}"))
                    })
                },
            ) {
                Ok(outcome) => outcome,
                Err(error) => return self.fail(error.to_string()),
            };
            self.identity = Some(identity);
            if outcome.last_sequence > self.last_sequence {
                self.last_sequence = outcome.last_sequence;
            }
            // Records after the covered sequence are still uncovered, so the
            // cadence that counts them must not reset until a checkpoint
            // covers the whole journal frontier.
            if covered_sequence >= self.last_sequence {
                self.cadence.reset_after_checkpoint();
            }
            if let Some(error) = outcome.compaction_error {
                return self.fail(error);
            }
            self.failed = None;
            return Ok(());
        };
        if checkpoint.sha256.is_empty() {
            return self.fail("Sheets recovery checkpoint readback has no digest".into());
        }

        // The migration pointer is durable, so its identity is authoritative
        // even if its separately ordered compaction reports an error.
        self.identity = Some(identity);
        self.last_sequence = durable_sequence;
        self.cadence.reset_after_checkpoint();
        if let Err(error) = self.journal.compact(durable_sequence) {
            return self.fail(error.to_string());
        }
        self.failed = None;
        Ok(())
    }

    fn publish_legacy_baseline(
        &mut self,
        package: &[u8],
        durable_sequence: u64,
        schema: &str,
        manifest: super::legacy_migration::LegacyManifest,
        identity: &RecoveryIdentity,
    ) -> Result<CheckpointMetadata, String> {
        let actual = super::legacy_migration::scan_legacy(&self.legacy_directory)?;
        super::legacy_migration::verify_expected_manifest(&manifest, &actual, false)?;
        let mut receipt =
            super::legacy_migration::prepared(manifest.clone(), durable_sequence, package, schema);
        let versioned_directory = self.journal.directory();
        let receipt_bytes = super::legacy_migration::encode_receipt(&receipt)?;
        super::legacy_migration::preflight(
            package.len() as u64,
            receipt_bytes.len() as u64,
            &manifest,
            versioned_directory,
            self.migration_limits_override(),
        )?;
        super::legacy_migration::persist_receipt_bytes(versioned_directory, &receipt_bytes)?;

        let metadata = self
            .journal
            .checkpoint(durable_sequence, schema, package)
            .map_err(|error| format!("blocked legacy migration checkpoint publication: {error}"))?;
        self.identity = Some(identity.clone());
        self.last_sequence = durable_sequence;

        let readback = self
            .journal
            .recover()
            .map_err(|error| format!("read back migrated Sheets checkpoint: {error}"))?;
        if !super::legacy_migration::checkpoint_matches(
            &receipt,
            readback.checkpoint.as_deref(),
            readback.checkpoint_metadata.as_ref(),
        ) {
            return Err("migrated Sheets checkpoint did not match its prepared receipt".into());
        }
        super::legacy_migration::mark_verified(&mut receipt);
        super::legacy_migration::persist_receipt(versioned_directory, &receipt)?;
        super::legacy_migration::remove_unchanged(
            &self.legacy_directory,
            super::legacy_migration::receipt_manifest(&receipt),
        )?;
        super::legacy_migration::mark_complete(&mut receipt);
        super::legacy_migration::persist_receipt(versioned_directory, &receipt)?;
        self.pending_legacy_migration = None;
        Ok(metadata)
    }

    #[cfg(test)]
    fn migration_limits_override(&self) -> Option<(u64, u64, u64)> {
        self.migration_limits_override
    }

    #[cfg(not(test))]
    fn migration_limits_override(&self) -> Option<(u64, u64, u64)> {
        None
    }

    pub(crate) fn mark_failed(&mut self, error: String) {
        self.failed = Some(error);
    }

    /// The latched recovery failure. While set, no further edit is journaled;
    /// only a successful complete checkpoint clears it.
    pub(crate) fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// The newest journaled sequence, whether or not a checkpoint covers it.
    pub(crate) fn last_sequence(&self) -> u64 {
        self.last_sequence
    }

    /// Whether the approved 16 MiB, 2,000-record, or five-minute checkpoint
    /// trigger has been reached for edits not yet covered by a checkpoint.
    pub(crate) fn checkpoint_due_at(&self, now: Instant) -> bool {
        self.failed.is_none() && self.identity.is_some() && self.cadence.is_due_at(now)
    }

    /// When the age trigger fires for the oldest uncovered edit, if any.
    pub(crate) fn checkpoint_deadline(&self) -> Option<Instant> {
        if self.failed.is_some() || self.identity.is_none() {
            return None;
        }
        self.cadence.next_deadline()
    }

    #[cfg(test)]
    pub(crate) fn set_cadence_limits_for_test(
        &mut self,
        limits: super::recovery_policy::CadenceLimits,
    ) {
        self.cadence.set_limits(limits);
    }

    /// Delete every recovery file in both stores after the user intentionally
    /// closed the workbook (saved it, or chose Discard). The lock files stay so
    /// another process cannot create a competing lock during deletion. This
    /// object must not record again afterwards.
    pub(crate) fn discard_all(&mut self) -> Result<(), String> {
        let versioned = versioned_directory_for(&self.legacy_directory)?;
        {
            let _lock = lock_recovery_directory(&versioned)
                .map_err(|error| format!("lock versioned Sheets recovery directory: {error}"))?;
            remove_store_entries(&versioned, &[WRITER_LOCK_FILE, ".checkpoint.lock"])?;
        }
        // The legacy directory is already locked by this object for its lifetime.
        remove_store_entries(&self.legacy_directory, &[".checkpoint.lock"])?;
        self.identity = None;
        self.last_sequence = 0;
        self.pending_legacy_migration = None;
        self.cadence.reset_after_checkpoint();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_migration_limits_for_test(
        &mut self,
        package: u64,
        retained: u64,
        temporary: u64,
    ) {
        self.migration_limits_override = Some((package, retained, temporary));
    }

    #[cfg(test)]
    pub(crate) fn migration_limits_for_test(&self) -> Option<(u64, u64, u64)> {
        self.migration_limits_override
    }

    #[cfg(test)]
    pub(crate) fn set_recovery_limits_for_test(
        &mut self,
        limits: super::recovery_policy::RecoveryLimits,
    ) {
        self.recovery_limits_override = Some(limits);
    }

    #[cfg(test)]
    pub(crate) fn last_sequence_for_test(&self) -> u64 {
        self.last_sequence
    }

    fn recovery_limits(&self) -> super::recovery_policy::RecoveryLimits {
        #[cfg(test)]
        if let Some(limits) = self.recovery_limits_override {
            return limits;
        }
        super::recovery_policy::APPROVED_RECOVERY_LIMITS
    }

    fn fail<T>(&mut self, error: String) -> Result<T, String> {
        self.failed = Some(error.clone());
        Err(error)
    }
}

fn encoded_record_bytes(record: &JournalRecord) -> u64 {
    // One JSON line plus its newline, as the journal stores it.
    serde_json::to_vec(record).map_or(record.payload.len() as u64, |bytes| bytes.len() as u64 + 1)
}

fn is_journal_limit_refusal(error: &ProductionError) -> bool {
    let ProductionError::InvalidData(message) = error else {
        return false;
    };
    [
        "journal record line is ",
        "journal bytes would total ",
        "journal bytes already total ",
        "journal would contain ",
    ]
    .iter()
    .any(|prefix| message.starts_with(prefix) && message.contains("exceeding the "))
}

fn is_recovery_capacity_refusal(error: &ProductionError) -> bool {
    let ProductionError::InvalidData(message) = error else {
        return false;
    };
    let Some(reason) = message.strip_prefix("recovery capacity refusal: ") else {
        return false;
    };
    [
        "recovery package limit exceeded (",
        "recovery retained-storage limit exceeded (",
        "recovery temporary-peak limit exceeded (",
    ]
    .iter()
    .any(|prefix| reason.starts_with(prefix))
}

fn remove_store_entries(directory: &Path, keep: &[&str]) -> Result<(), String> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("read Sheets recovery directory: {error}")),
    };
    for entry in entries {
        let entry = entry.map_err(|error| format!("read Sheets recovery entry: {error}"))?;
        if keep.iter().any(|name| entry.file_name() == *name) {
            continue;
        }
        let path = entry.path();
        let is_dir = fs::symlink_metadata(&path)
            .map_err(|error| format!("inspect Sheets recovery entry: {error}"))?
            .file_type()
            .is_dir();
        let removed = if is_dir {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        removed.map_err(|error| format!("remove Sheets recovery entry: {error}"))?;
    }
    Ok(())
}

pub(crate) fn versioned_directory_for(legacy_directory: &Path) -> Result<PathBuf, String> {
    let name = legacy_directory
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Sheets recovery directory has no valid name".to_string())?;
    Ok(legacy_directory.with_file_name(format!("{name}{VERSIONED_DIRECTORY_SUFFIX}")))
}

#[cfg(test)]
pub(crate) fn remove_test_recovery_data(legacy_directory: &Path) {
    let _ = fs::remove_dir_all(legacy_directory);
    if let Ok(versioned_directory) = versioned_directory_for(legacy_directory) {
        let _ = fs::remove_dir_all(versioned_directory);
    }
}

fn new_identity_id() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let sequence = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}-{:x}", std::process::id(), timestamp, sequence)
}

/// The source path as the store records it: absolute, and only when it is valid
/// UTF-8. A path that cannot be recorded restores as untitled, which keeps the
/// draft and never writes it to the wrong file.
fn recorded_source(source: Option<&Path>) -> Option<PathBuf> {
    let source = source?;
    let absolute = std::path::absolute(source).unwrap_or_else(|_| source.to_path_buf());
    absolute.to_str().is_some().then_some(absolute)
}

fn encode_checkpoint_identity(identity: &RecoveryIdentity) -> String {
    let mut schema = format!(
        "{VERSIONED_SCHEMA_PREFIX};session={};workbook={};baseline={}",
        identity.session_id, identity.workbook_id, identity.baseline_id
    );
    if let Some(source) = identity.source.as_deref().and_then(Path::to_str) {
        // Hex keeps ';' and '=' in a file name from reading as schema syntax.
        schema.push_str(";source=");
        schema.push_str(&hex_encode(source.as_bytes()));
    }
    schema
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let digits = text.as_bytes();
    if !digits.len().is_multiple_of(2) || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let value = |digit: u8| (digit as char).to_digit(16).map(|value| value as u8);
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some(value(pair[0])? * 16 + value(pair[1])?))
        .collect()
}

pub(super) fn parse_checkpoint_identity(schema: &str) -> Result<RecoveryIdentity, String> {
    let mut parts = schema.split(';');
    let version = parts.next().unwrap_or_default();
    if version != VERSIONED_SCHEMA_PREFIX {
        return Err(format!(
            "unsupported Sheets recovery checkpoint version: {version}"
        ));
    }
    let session_id = parts
        .next()
        .and_then(|part| part.strip_prefix("session="))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "Sheets recovery checkpoint has no session identity".to_string())?;
    let workbook_id = parts
        .next()
        .and_then(|part| part.strip_prefix("workbook="))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "Sheets recovery checkpoint has no workbook identity".to_string())?;
    let baseline_id = parts
        .next()
        .and_then(|part| part.strip_prefix("baseline="))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "Sheets recovery checkpoint has no baseline identity".to_string())?;
    // Checkpoints written before the source was recorded have no such field.
    let source = match parts.next() {
        None => None,
        Some(part) => {
            let encoded = part.strip_prefix("source=").ok_or_else(|| {
                "Sheets recovery checkpoint identity has extra fields".to_string()
            })?;
            let bytes = hex_decode(encoded)
                .ok_or_else(|| "Sheets recovery checkpoint source is not valid hex".to_string())?;
            let text = String::from_utf8(bytes)
                .map_err(|_| "Sheets recovery checkpoint source is not UTF-8".to_string())?;
            if text.is_empty() {
                return Err("Sheets recovery checkpoint source is empty".into());
            }
            Some(PathBuf::from(text))
        }
    };
    if parts.next().is_some() {
        return Err("Sheets recovery checkpoint identity has extra fields".into());
    }
    Ok(RecoveryIdentity {
        session_id: session_id.to_string(),
        workbook_id: workbook_id.to_string(),
        baseline_id: baseline_id.to_string(),
        source,
    })
}

fn decode_batch(record: &JournalRecord) -> Result<CellEditBatch, String> {
    serde_json::from_slice(&record.payload).map_err(|error| {
        format!(
            "Sheets recovery record {} is invalid: {error}",
            record.sequence
        )
    })
}

fn validate_batch(
    batch: &CellEditBatch,
    identity: &RecoveryIdentity,
    predecessor_sequence: u64,
    sheets: &[Sheet],
) -> Result<(), String> {
    if batch.format_version != RECORD_VERSION {
        return Err(format!(
            "unsupported Sheets recovery edit version {}",
            batch.format_version
        ));
    }
    if batch.session_id != identity.session_id {
        return Err("Sheets recovery edit session identity does not match its checkpoint".into());
    }
    if batch.workbook_id != identity.workbook_id {
        return Err("Sheets recovery edit workbook identity does not match its checkpoint".into());
    }
    if batch.baseline_id != identity.baseline_id {
        return Err("Sheets recovery edit baseline identity does not match its checkpoint".into());
    }
    if batch.predecessor_sequence != predecessor_sequence {
        return Err(format!(
            "Sheets recovery predecessor {} does not match sequence {predecessor_sequence}",
            batch.predecessor_sequence
        ));
    }
    if batch.active_sheet >= sheets.len() {
        return Err(format!(
            "Sheets recovery active tab {} is outside the workbook",
            batch.active_sheet
        ));
    }
    let mut seen = HashSet::with_capacity(batch.edits.len());
    for edit in &batch.edits {
        if edit.sheet >= sheets.len() {
            return Err(format!(
                "Sheets recovery edit targets missing sheet {}",
                edit.sheet
            ));
        }
        if !seen.insert((edit.sheet, edit.row, edit.col)) {
            return Err("Sheets recovery batch contains duplicate cell assignments".into());
        }
    }
    Ok(())
}

fn apply_batch(sheets: &mut [Sheet], active_sheet: &mut usize, batch: &CellEditBatch) {
    // The entire batch was validated before this function can mutate the
    // candidate workbook.
    for edit in &batch.edits {
        let sheet = &mut sheets[edit.sheet];
        let cell = CellRef {
            row: edit.row,
            col: edit.col,
        };
        match &edit.raw {
            Some(raw) => sheet.set_raw(cell, raw.clone()),
            None => {
                sheet.clear_cell(cell);
            }
        }
    }
    *active_sheet = batch.active_sheet;
}

// SnapshotRecovery::open repairs a torn legacy tail in place. Read the legacy
// formats directly with the same committed-prefix, digest, and monotonicity
// checks so startup does not rewrite or copy any old recovery data.
fn read_legacy_payload(directory: &Path) -> Result<Option<Vec<u8>>, String> {
    let (checkpoint, metadata) = read_legacy_checkpoint(directory)?;
    let checkpoint_sequence = metadata
        .as_ref()
        .map_or(0, |metadata| metadata.last_sequence);
    Ok(read_legacy_records_after(directory, checkpoint_sequence)?.or(checkpoint))
}

fn read_legacy_records_after(
    directory: &Path,
    checkpoint_sequence: u64,
) -> Result<Option<Vec<u8>>, String> {
    read_legacy_records_after_with_package_limit::<LEGACY_PACKAGE_BYTE_LIMIT>(
        directory,
        checkpoint_sequence,
    )
}

pub(super) fn read_legacy_records_after_with_package_limit<const MAX_BYTES: usize>(
    directory: &Path,
    checkpoint_sequence: u64,
) -> Result<Option<Vec<u8>>, String> {
    let path = directory.join(JOURNAL_FILE);
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("inspect legacy Sheets journal: {error}")),
    }
    let file = super::recovery_policy::open_bounded_file(
        &path,
        super::recovery_policy::MAX_RETAINED_RECOVERY_BYTES,
        "legacy Sheets journal",
    )?;
    let read_limit = super::recovery_policy::MAX_RETAINED_RECOVERY_BYTES
        .checked_add(1)
        .ok_or_else(|| "legacy Sheets journal limit cannot be incremented".to_string())?;
    let mut reader = BufReader::new(file.take(read_limit));
    let mut line = Vec::new();
    let mut journal_bytes = 0_u64;
    let mut previous_sequence = 0;
    let mut newest_payload = None;
    let mut line_number = 0;
    loop {
        line.clear();
        let bytes_read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| format!("read legacy Sheets journal: {error}"))?;
        if bytes_read == 0 {
            break;
        }
        journal_bytes = journal_bytes
            .checked_add(bytes_read as u64)
            .ok_or_else(|| "legacy Sheets journal byte count overflow".to_string())?;
        if journal_bytes > super::recovery_policy::MAX_RETAINED_RECOVERY_BYTES {
            return Err(format!(
                "legacy Sheets journal exceeds its {} byte retained limit",
                super::recovery_policy::MAX_RETAINED_RECOVERY_BYTES
            ));
        }
        let committed = line.last() == Some(&b'\n');
        if committed {
            line.pop();
        }
        if !committed {
            // Match RecoveryJournal's rule: a record needs its final newline
            // delimiter to be committed. Still reject invalid UTF-8 anywhere
            // in the legacy journal, as its shared reader does.
            std::str::from_utf8(&line)
                .map_err(|error| format!("legacy Sheets journal is not UTF-8: {error}"))?;
            break;
        }
        line_number += 1;
        let final_record = reader
            .fill_buf()
            .map_err(|error| format!("read legacy Sheets journal: {error}"))?
            .is_empty();
        process_legacy_record_line_with_limit::<MAX_BYTES>(
            &line,
            final_record,
            line_number,
            checkpoint_sequence,
            &mut previous_sequence,
            &mut newest_payload,
        )?;
        line.clear();
    }
    Ok(newest_payload)
}

fn process_legacy_record_line_with_limit<const MAX_BYTES: usize>(
    line: &[u8],
    tolerate_invalid_final_record: bool,
    line_number: usize,
    checkpoint_sequence: u64,
    previous_sequence: &mut u64,
    newest_payload: &mut Option<Vec<u8>>,
) -> Result<(), String> {
    let line = std::str::from_utf8(line)
        .map_err(|error| format!("legacy Sheets journal is not UTF-8: {error}"))?;
    if line.trim().is_empty() {
        return Ok(());
    }
    let record: LegacyJournalRecord<MAX_BYTES> = match serde_json::from_str(line) {
        Ok(record) => record,
        Err(error)
            if error
                .to_string()
                .contains(LEGACY_PACKAGE_LIMIT_ERROR_MARKER) =>
        {
            return Err(format!("legacy Sheets journal line {line_number}: {error}"));
        }
        Err(_) if tolerate_invalid_final_record => return Ok(()),
        Err(error) => return Err(format!("legacy Sheets journal line {line_number}: {error}")),
    };
    let checksum =
        loom_package::manifest::Checksum::from_bytes(loom_package::zip::sha256(&record.payload.0))
            .to_hex();
    if checksum != record.payload_sha256 {
        return Err(format!(
            "legacy Sheets journal operation {} payload digest mismatch",
            record.operation_id
        ));
    }
    if record.sequence <= *previous_sequence {
        return Err(format!(
            "legacy Sheets journal sequence {} is not monotonic",
            record.sequence
        ));
    }
    *previous_sequence = record.sequence;
    if record.sequence > checkpoint_sequence {
        *newest_payload = Some(record.payload.0);
    }
    Ok(())
}

fn read_legacy_checkpoint(
    directory: &Path,
) -> Result<(Option<Vec<u8>>, Option<CheckpointMetadata>), String> {
    #[cfg(windows)]
    if let Some(pointer) = latest_commit_pointer(directory)? {
        let (bytes, metadata) = read_legacy_generation(directory, pointer.generation)?;
        if metadata != pointer.metadata() {
            return Err(format!(
                "legacy Sheets checkpoint generation {} does not match its commit record",
                pointer.generation
            ));
        }
        return Ok((Some(bytes), Some(metadata)));
    }

    let metadata_path = directory.join(CHECKPOINT_METADATA_FILE);
    let payload_path = directory.join(CHECKPOINT_FILE);
    if !metadata_path.exists() {
        if payload_path.exists() {
            return Err("legacy Sheets checkpoint metadata and payload must both exist".into());
        }
        return Ok((None, None));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&super::recovery_policy::read_bounded_file(
            &metadata_path,
            super::recovery_policy::MAX_RECOVERY_METADATA_BYTES,
            "legacy Sheets checkpoint metadata",
        )?)
        .map_err(|error| format!("legacy Sheets checkpoint metadata is invalid: {error}"))?;
    if value.get("generation").is_some() {
        let pointer: CheckpointIdentity = serde_json::from_value(value)
            .map_err(|error| format!("legacy Sheets checkpoint pointer is invalid: {error}"))?;
        let (bytes, metadata) = read_legacy_generation(directory, pointer.generation)?;
        if metadata != pointer.metadata() {
            return Err(format!(
                "legacy Sheets checkpoint generation {} does not match its pointer",
                pointer.generation
            ));
        }
        return Ok((Some(bytes), Some(metadata)));
    }
    if !payload_path.exists() {
        return Err("legacy Sheets checkpoint metadata and payload must both exist".into());
    }
    let metadata: CheckpointMetadata = serde_json::from_value(value)
        .map_err(|error| format!("legacy Sheets checkpoint metadata is invalid: {error}"))?;
    let bytes = super::recovery_policy::read_bounded_file(
        &payload_path,
        super::recovery_policy::MAX_RECOVERY_PACKAGE_BYTES,
        "legacy Sheets checkpoint payload",
    )?;
    verify_legacy_checkpoint_digest(&bytes, &metadata.sha256)?;
    Ok((Some(bytes), Some(metadata)))
}

#[cfg(windows)]
fn latest_commit_pointer(directory: &Path) -> Result<Option<CheckpointIdentity>, String> {
    let mut latest: Option<(u64, PathBuf)> = None;
    if !directory.exists() {
        return Ok(None);
    }
    for entry in fs::read_dir(directory)
        .map_err(|error| format!("read legacy Sheets recovery directory: {error}"))?
    {
        let entry = entry.map_err(|error| format!("read legacy Sheets recovery entry: {error}"))?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let generation = name
            .strip_prefix(COMMIT_PREFIX)
            .and_then(|name| name.strip_suffix(COMMIT_SUFFIX))
            .and_then(|generation| generation.parse::<u64>().ok());
        if let Some(generation) = generation {
            if latest
                .as_ref()
                .map_or(true, |(current, _)| generation > *current)
            {
                latest = Some((generation, entry.path()));
            }
        }
    }
    let Some((generation, path)) = latest else {
        return Ok(None);
    };
    let pointer: CheckpointIdentity =
        serde_json::from_slice(&super::recovery_policy::read_bounded_file(
            &path,
            super::recovery_policy::MAX_RECOVERY_METADATA_BYTES,
            "legacy Sheets commit record",
        )?)
        .map_err(|error| format!("legacy Sheets commit record is invalid: {error}"))?;
    if pointer.generation != generation {
        return Err(format!(
            "legacy Sheets commit record {generation} names generation {}",
            pointer.generation
        ));
    }
    Ok(Some(pointer))
}

fn read_legacy_generation(
    directory: &Path,
    generation: u64,
) -> Result<(Vec<u8>, CheckpointMetadata), String> {
    let payload_path = directory.join(format!(
        "{GENERATION_PREFIX}{generation}{GENERATION_PAYLOAD_SUFFIX}"
    ));
    let metadata_path = directory.join(format!(
        "{GENERATION_PREFIX}{generation}{GENERATION_METADATA_SUFFIX}"
    ));
    if !payload_path.exists() || !metadata_path.exists() {
        return Err(format!(
            "legacy Sheets checkpoint generation {generation} is incomplete"
        ));
    }
    let metadata: CheckpointMetadata =
        serde_json::from_slice(&super::recovery_policy::read_bounded_file(
            &metadata_path,
            super::recovery_policy::MAX_RECOVERY_METADATA_BYTES,
            "legacy Sheets generation metadata",
        )?)
        .map_err(|error| format!("legacy Sheets generation metadata is invalid: {error}"))?;
    let bytes = super::recovery_policy::read_bounded_file(
        &payload_path,
        super::recovery_policy::MAX_RECOVERY_PACKAGE_BYTES,
        "legacy Sheets generation payload",
    )?;
    verify_legacy_checkpoint_digest(&bytes, &metadata.sha256)?;
    Ok((bytes, metadata))
}

fn verify_legacy_checkpoint_digest(bytes: &[u8], expected: &str) -> Result<(), String> {
    let actual =
        loom_package::manifest::Checksum::from_bytes(loom_package::zip::sha256(bytes)).to_hex();
    if actual != expected {
        return Err("legacy Sheets checkpoint digest mismatch".into());
    }
    Ok(())
}

/// Submit-time journaling for the workbook worker, defined here beside
/// the recovery writer it drives: an edit is appended durably before it is
/// queued, so acceptance never depends on the calculation worker reaching it.
impl crate::workbook_worker::WorkbookWorker {
    /// Journal one accepted edit (or an active-tab move, with `edit: None`)
    /// on the calling thread. Any reason not to journal — the gate, a
    /// non-recoverable mirror, an out-of-range sheet, an open gap, no
    /// baseline yet, or a latched failure — opens (or extends) the journal
    /// gap instead; the worker journals queued gap edits when it applies
    /// them, in submit order.
    pub(super) fn journal_at_submit(
        &self,
        revision: u64,
        active_sheet: usize,
        edit: Option<(usize, CellRef, Option<String>)>,
    ) -> crate::workbook_worker::SubmitDurability {
        let sheet_count = self.shared.sheet_count.load(Ordering::SeqCst);
        let out_of_range = sheet_count == 0
            || active_sheet >= sheet_count
            || edit
                .as_ref()
                .is_some_and(|(sheet, _, _)| *sheet >= sheet_count);
        if out_of_range
            || self.shared.journal_gate_revision.load(Ordering::SeqCst) != 0
            || !self.shared.mirror_recoverable.load(Ordering::SeqCst)
            || self.shared.protection_queued.load(Ordering::SeqCst)
        {
            self.mark_journal_gap(revision);
            return crate::workbook_worker::SubmitDurability::DeferredToWorker;
        }
        let mut gap = self
            .shared
            .journal_gap
            .lock()
            .expect("Sheets journal gap lock");
        if gap.open {
            gap.through_revision = gap.through_revision.max(revision);
            return crate::workbook_worker::SubmitDurability::DeferredToWorker;
        }
        let mut slot = lock_recovery(&self.shared);
        let Some(recovery) = slot.as_mut() else {
            gap.open = true;
            gap.through_revision = gap.through_revision.max(revision);
            return crate::workbook_worker::SubmitDurability::DeferredToWorker;
        };
        let edits: Vec<(usize, CellRef, Option<String>)> = edit.into_iter().collect();
        match recovery.record_cells_journal_only(active_sheet, edits) {
            BatchAppend::Appended { sequence, .. } => {
                drop(slot);
                drop(gap);
                if let Ok(mut journaled) = self.shared.journaled_revisions.lock() {
                    journaled.insert(revision, sequence);
                }
                crate::workbook_worker::SubmitDurability::Journaled { sequence }
            }
            BatchAppend::Failed(_) => {
                // The latch stays in the writer; the worker mirrors it into
                // the shared pause when it applies this batch, preserving
                // the admission timing edits already in flight rely on.
                gap.open = true;
                gap.through_revision = gap.through_revision.max(revision);
                crate::workbook_worker::SubmitDurability::DeferredToWorker
            }
            BatchAppend::NeedsCheckpoint | BatchAppend::NoBaseline => {
                gap.open = true;
                gap.through_revision = gap.through_revision.max(revision);
                crate::workbook_worker::SubmitDurability::DeferredToWorker
            }
        }
    }

    fn mark_journal_gap(&self, revision: u64) {
        if let Ok(mut gap) = self.shared.journal_gap.lock() {
            gap.open = true;
            gap.through_revision = gap.through_revision.max(revision);
        }
    }
}
