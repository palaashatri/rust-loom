use loom_sheets_core::{CellRef, Sheet};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::CellUpdate;

pub(super) enum PendingUpdate {
    Cell(CellUpdate),
    Replace {
        revision: u64,
        active_sheet: usize,
        sheets: Vec<Sheet>,
        source: Option<PathBuf>,
    },
    Active {
        revision: u64,
        active_sheet: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubmitDurability {
    Journaled { sequence: u64 },
    DeferredToWorker,
}

#[derive(Default)]
pub(super) struct PendingBatch {
    pub(super) revision: u64,
    pub(super) active_sheet: usize,
    pub(super) active_revision: Option<u64>,
    pub(super) replacement: Option<Vec<Sheet>>,
    pub(super) replacement_source: Option<PathBuf>,
    pub(super) cells: HashMap<(usize, CellRef), Option<String>>,
    /// The revision that produced each cell's current value, so the worker
    /// can tell edits already journaled at submit time from ones it must
    /// journal itself.
    pub(super) cell_revisions: HashMap<(usize, CellRef), u64>,
}

impl PendingBatch {
    pub(super) fn merge(&mut self, update: PendingUpdate) {
        let revision = match &update {
            PendingUpdate::Cell(update) => update.revision,
            PendingUpdate::Replace { revision, .. } | PendingUpdate::Active { revision, .. } => {
                *revision
            }
        };
        if revision < self.revision {
            return;
        }
        self.revision = revision;

        match update {
            PendingUpdate::Cell(update) => {
                self.active_sheet = update.active_sheet;
                self.cell_revisions
                    .insert((update.sheet, update.cell), update.revision);
                self.cells.insert((update.sheet, update.cell), update.raw);
            }
            PendingUpdate::Replace {
                active_sheet,
                sheets,
                source,
                ..
            } => {
                self.active_sheet = active_sheet;
                self.active_revision = None;
                self.replacement = Some(sheets);
                self.replacement_source = source;
                self.cells.clear();
                self.cell_revisions.clear();
            }
            PendingUpdate::Active {
                revision,
                active_sheet,
            } => {
                self.active_sheet = active_sheet;
                self.active_revision = Some(revision);
            }
        }
    }
}

pub(super) fn release_journal_gate_through(gate: &AtomicU64, batch_revision: u64) {
    let mut current = gate.load(Ordering::SeqCst);
    while current != 0 && current <= batch_revision {
        match gate.compare_exchange_weak(current, 0, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
}
