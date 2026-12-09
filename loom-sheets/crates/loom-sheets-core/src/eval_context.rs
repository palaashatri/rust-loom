//! Scoped thread-local evaluation context for sparse range queries,
//! snapshotted volatile functions (`NOW`, `TODAY`), current cell coordinates,
//! hidden-row checks (`SUBTOTAL`), and hard evaluation-budget enforcement.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{BandedMap, CalcError, Cell, CellRef, Sheet};

/// Maximum number of cells that dense-materializing operations (operators,
/// `TRANSPOSE`, `SORT`, `FILTER`, etc.) may allocate for a single range.
pub(crate) const MAX_DENSE_RANGE_CELLS: usize = 250_000;

/// Hard per-evaluation operation budget to prevent CPU/memory exhaustion.
pub(crate) const MAX_EVAL_OPS: usize = 2_000_000;

pub(crate) struct EvalSession {
    active_sheet: usize,
    current_cell: Option<CellRef>,
    sheets_cells: Vec<BandedMap<Cell>>,
    sheets_hidden_rows: Vec<BTreeSet<u32>>,
    sheets_names: HashMap<String, usize>,
    extra_occupied: Vec<BTreeSet<CellRef>>,
    temp_overlay: BTreeSet<CellRef>,
    volatile_now_serial: f64,
    volatile_today_serial: f64,
    ops_used: StdCell<usize>,
}

thread_local! {
    static SESSION: RefCell<Option<EvalSession>> = const { RefCell::new(None) };
}

pub(crate) struct EvalGuard {
    prev: Option<EvalSession>,
}

impl Drop for EvalGuard {
    fn drop(&mut self) {
        SESSION.with(|cell| {
            *cell.borrow_mut() = self.prev.take();
        });
    }
}

pub(crate) fn enter_session(sheets: &[Sheet], active_sheet: usize) -> EvalGuard {
    let (now_serial, today_serial) = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => (
            elapsed.as_secs_f64() / 86_400.0,
            (elapsed.as_secs() / 86_400) as f64,
        ),
        Err(_) => (0.0, 0.0),
    };
    let mut sheets_names = HashMap::new();
    for (idx, s) in sheets.iter().enumerate() {
        sheets_names
            .entry(s.name.to_ascii_lowercase())
            .or_insert(idx);
    }
    let session = EvalSession {
        active_sheet,
        current_cell: None,
        sheets_cells: sheets.iter().map(|s| s.cells.clone()).collect(),
        sheets_hidden_rows: sheets.iter().map(|s| s.hidden_rows.clone()).collect(),
        sheets_names,
        extra_occupied: vec![BTreeSet::new(); sheets.len()],
        temp_overlay: BTreeSet::new(),
        volatile_now_serial: now_serial,
        volatile_today_serial: today_serial,
        ops_used: StdCell::new(0),
    };
    let prev = SESSION.with(|cell| cell.borrow_mut().replace(session));
    EvalGuard { prev }
}

pub(crate) fn set_active_cell(sheet_idx: usize, cell: Option<CellRef>) {
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut() {
            session.active_sheet = sheet_idx;
            session.current_cell = cell;
        }
    });
}

pub(crate) fn record_spilled_cell(sheet_idx: usize, cell: CellRef) {
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut() {
            if let Some(set) = session.extra_occupied.get_mut(sheet_idx) {
                set.insert(cell);
            }
        }
    });
}

pub(crate) fn set_temp_overlay(cells: impl IntoIterator<Item = CellRef>) {
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut() {
            session.temp_overlay = cells.into_iter().collect();
        }
    });
}

pub(crate) fn clear_temp_overlay() {
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut() {
            session.temp_overlay.clear();
        }
    });
}

pub(crate) fn current_cell() -> Option<CellRef> {
    SESSION.with(|s| s.borrow().as_ref().and_then(|sess| sess.current_cell))
}

pub(crate) fn now_serial() -> f64 {
    SESSION.with(|s| {
        s.borrow().as_ref().map_or_else(
            || match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(elapsed) => elapsed.as_secs_f64() / 86_400.0,
                Err(_) => 0.0,
            },
            |sess| sess.volatile_now_serial,
        )
    })
}

pub(crate) fn today_serial() -> f64 {
    SESSION.with(|s| {
        s.borrow().as_ref().map_or_else(
            || match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(elapsed) => (elapsed.as_secs() / 86_400) as f64,
                Err(_) => 0.0,
            },
            |sess| sess.volatile_today_serial,
        )
    })
}

pub(crate) fn is_row_hidden(row: u32) -> bool {
    SESSION.with(|s| {
        s.borrow()
            .as_ref()
            .and_then(|sess| sess.sheets_hidden_rows.get(sess.active_sheet))
            .is_some_and(|hidden| hidden.contains(&row))
    })
}

/// Whether `name` is the sheet currently being evaluated (for resolving
/// same-sheet `INDIRECT("Sheet!A1")` references through the local lookup;
/// dynamic cross-sheet references are rewritten to static foreign nodes by
/// workbook rewrite passes before the final evaluation).
pub(crate) fn is_active_sheet(name: &str) -> bool {
    SESSION.with(|s| {
        s.borrow().as_ref().is_some_and(|sess| {
            sess.sheets_names
                .get(&name.to_ascii_lowercase())
                .is_some_and(|&idx| idx == sess.active_sheet)
        })
    })
}

pub(crate) fn raw_cell(sheet_opt: Option<&str>, cell: CellRef) -> Option<String> {
    SESSION.with(|s| {
        let borrow = s.borrow();
        let sess = borrow.as_ref()?;
        let idx = match sheet_opt {
            Some(name) => *sess.sheets_names.get(&name.to_ascii_lowercase())?,
            None => sess.active_sheet,
        };
        sess.sheets_cells
            .get(idx)?
            .get(&cell)
            .map(|c| c.raw.clone())
    })
}

pub(crate) fn sheet_used_extent() -> Option<(u32, u32, u32, u32)> {
    SESSION.with(|s| {
        let borrow = s.borrow();
        let sess = borrow.as_ref()?;
        let cells = sess.sheets_cells.get(sess.active_sheet)?;
        let mut ext = cells
            .extent()
            .map(|e| (e.min_col, e.min_row, e.max_col, e.max_row));
        if let Some(extra) = sess.extra_occupied.get(sess.active_sheet) {
            for c in extra {
                ext = Some(match ext {
                    None => (c.col, c.row, c.col, c.row),
                    Some((mc, mr, xc, xr)) => {
                        (mc.min(c.col), mr.min(c.row), xc.max(c.col), xr.max(c.row))
                    }
                });
            }
        }
        ext
    })
}

/// Return occupied cell coordinates inside `start..=end` on the active sheet
/// in row-major order, or `None` if no `EvalSession` is active.
pub(crate) fn occupied_in_range(start: CellRef, end: CellRef) -> Option<Vec<CellRef>> {
    SESSION.with(|s| {
        let borrow = s.borrow();
        let sess = borrow.as_ref()?;
        let cells = sess.sheets_cells.get(sess.active_sheet)?;
        let min_row = start.row.min(end.row);
        let max_row = start.row.max(end.row);
        let min_col = start.col.min(end.col);
        let max_col = start.col.max(end.col);
        let mut out: Vec<CellRef> = cells.iter_range(start, end).map(|(c, _)| *c).collect();
        if let Some(extra) = sess.extra_occupied.get(sess.active_sheet) {
            let lo = CellRef {
                row: min_row,
                col: min_col,
            };
            let hi = CellRef {
                row: max_row,
                col: max_col,
            };
            for &c in extra.range(lo..=hi) {
                if c.col >= min_col && c.col <= max_col && !cells.contains_key(&c) {
                    out.push(c);
                }
            }
            out.sort();
        }
        if !sess.temp_overlay.is_empty() {
            let lo = CellRef {
                row: min_row,
                col: min_col,
            };
            let hi = CellRef {
                row: max_row,
                col: max_col,
            };
            for &c in sess.temp_overlay.range(lo..=hi) {
                if c.col >= min_col && c.col <= max_col {
                    out.push(c);
                }
            }
            out.sort();
            out.dedup();
        }
        Some(out)
    })
}

pub(crate) fn consume_ops(n: usize) -> Result<(), CalcError> {
    SESSION.with(|s| {
        let borrow = s.borrow();
        let Some(sess) = borrow.as_ref() else {
            return Ok(());
        };
        let next = sess.ops_used.get().saturating_add(n);
        if next > MAX_EVAL_OPS {
            return Err(CalcError::Num);
        }
        sess.ops_used.set(next);
        Ok(())
    })
}

/// Restart the per-evaluation operation budget. Workbook dynamic-`INDIRECT`
/// rewrite passes each get the same budget a fresh evaluation would have.
pub(crate) fn reset_ops() {
    SESSION.with(|s| {
        if let Some(sess) = s.borrow().as_ref() {
            sess.ops_used.set(0);
        }
    });
}

/// Forget spill placements recorded in the session. Called when a workbook
/// rewrite pass restarts evaluation from the literal snapshot, so stale
/// spill coordinates from the previous pass cannot leak into range scans.
pub(crate) fn clear_spilled_cells() {
    SESSION.with(|s| {
        if let Some(sess) = s.borrow_mut().as_mut() {
            for set in &mut sess.extra_occupied {
                set.clear();
            }
            sess.temp_overlay.clear();
        }
    });
}

pub(crate) fn range_area(start: CellRef, end: CellRef) -> usize {
    let rows = (start.row.max(end.row) - start.row.min(end.row)) as usize + 1;
    let cols = (start.col.max(end.col) - start.col.min(end.col)) as usize + 1;
    rows.saturating_mul(cols)
}
