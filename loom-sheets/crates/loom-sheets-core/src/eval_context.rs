//! Scoped thread-local evaluation context for sparse range queries,
//! snapshotted volatile functions (`NOW`, `TODAY`), current cell coordinates,
//! hidden-row checks (`SUBTOTAL`), and hard evaluation-budget enforcement.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{BandedMap, CalcError, Cell, CellRef, Sheet};

/// Maximum number of cells that dense-materializing operations (operators,
/// `TRANSPOSE`, `SORT`, `FILTER`, etc.) may allocate for a single range.
pub(crate) const MAX_DENSE_RANGE_CELLS: usize = 250_000;

/// Hard per-evaluation operation budget to prevent CPU/memory exhaustion.
pub(crate) const MAX_EVAL_OPS: usize = 2_000_000;

/// Excel's longest allowed cell text, in characters (#128). Enforced at
/// every text-producing operation (`&`, CONCATENATE/CONCAT, TEXTJOIN,
/// SUBSTITUTE, UPPER/LOWER, ...) and on final formula results, so a
/// doubling text chain errors at `#VALUE!` instead of growing without
/// bound. REPT already enforced this limit; the producers now share it.
pub(crate) const MAX_TEXT_CHARS: usize = 32_767;
pub(crate) const MAX_BROADCAST_TEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CRITERIA_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CRITERIA_CACHE_ENTRIES: usize = 256;

/// Whether `text` has more than [`MAX_TEXT_CHARS`] characters. Stops
/// counting one past the cap, so hostile inputs stay cheap to reject.
pub(crate) fn text_exceeds_cap(text: &str) -> bool {
    text.chars().take(MAX_TEXT_CHARS + 1).count() > MAX_TEXT_CHARS
}

/// A text value, or `#VALUE!` when it exceeds the cell-text cap.
pub(crate) fn capped_text_value(text: String) -> crate::Value {
    if text_exceeds_cap(&text) {
        crate::Value::Error(crate::CalcError::Value)
    } else {
        crate::Value::Text(text)
    }
}

/// Per-range value histogram for equality `COUNTIF` (#131), built once
/// per evaluation session and shared by every matching criteria cell:
/// a "duplicates" column then costs one range scan plus O(1) lookups
/// instead of one scan per cell. Buckets mirror `criteria_matches`
/// exactly for `=` criteria without wildcards: numeric cells count
/// under their exact value and separately under their display text
/// (numeric operands never double-count them), every other value
/// (text/bool/empty/error) under its ASCII-lowercased display text,
/// and sparklines under nothing (they never match `=`).
pub(crate) struct CriteriaHistogram {
    pub(crate) numeric: HashMap<u64, usize>,
    pub(crate) text: HashMap<String, usize>,
    pub(crate) number_display: HashMap<String, usize>,
    /// Positions in the range, occupied or not.
    pub(crate) area: u64,
    /// Stored/spilled positions inside the range.
    pub(crate) occupied_count: u64,
}

impl CriteriaHistogram {
    pub(crate) fn estimated_bytes(&self) -> usize {
        let num_bytes =
            self.numeric.len() * (std::mem::size_of::<u64>() + std::mem::size_of::<usize>() + 16);
        let text_bytes: usize = self
            .text
            .keys()
            .map(|k| {
                k.capacity() + std::mem::size_of::<String>() + std::mem::size_of::<usize>() + 16
            })
            .sum();
        let disp_bytes: usize = self
            .number_display
            .keys()
            .map(|k| {
                k.capacity() + std::mem::size_of::<String>() + std::mem::size_of::<usize>() + 16
            })
            .sum();
        std::mem::size_of::<Self>() + num_bytes + text_bytes + disp_bytes
    }
}

type CriteriaCacheKey = (usize, u32, u32, u32, u32);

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
    criteria_cache: HashMap<CriteriaCacheKey, Rc<CriteriaHistogram>>,
    criteria_cache_order: VecDeque<CriteriaCacheKey>,
    criteria_cache_bytes: usize,
    criteria_cache_enabled: bool,
}

impl EvalSession {
    fn clear_criteria_cache(&mut self) {
        self.criteria_cache.clear();
        self.criteria_cache_order.clear();
        self.criteria_cache_bytes = 0;
    }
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
        criteria_cache: HashMap::new(),
        criteria_cache_order: VecDeque::new(),
        criteria_cache_bytes: 0,
        criteria_cache_enabled: true,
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
            // A placement can change values a cached histogram counted.
            session.criteria_cache.clear();
        }
    });
}

pub(crate) fn set_temp_overlay(cells: impl IntoIterator<Item = CellRef>) {
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut() {
            session.temp_overlay = cells.into_iter().collect();
            // Synthetic overlay cells reuse local coordinates; a cached
            // histogram must never leak across overlays.
            session.criteria_cache.clear();
        }
    });
}

pub(crate) fn clear_temp_overlay() {
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut() {
            session.temp_overlay.clear();
            session.criteria_cache.clear();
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

/// Whether `name` names any sheet in the active evaluation session
/// (for ROW/ROWS-style position reads of a sheet-qualified reference,
/// which are `#REF!` for an unknown sheet, as in Excel).
pub(crate) fn sheet_exists(name: &str) -> bool {
    SESSION.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|sess| sess.sheets_names.contains_key(&name.to_ascii_lowercase()))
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
        if let Some(sess) = s.borrow_mut().as_mut() {
            sess.ops_used.set(0);
            // A fresh pass re-evaluates against a fresh literal snapshot.
            sess.clear_criteria_cache();
        }
    });
}

/// Enable or disable the per-session criteria histogram cache. The
/// workbook driver disables it while spill tracking is active (spill
/// rereads must see every cell through the tracking lookup) and the
/// incremental cache disables it (its ordering is dependency-driven,
/// not phase-driven).
pub(crate) fn set_criteria_cache_enabled(enabled: bool) {
    SESSION.with(|s| {
        if let Some(sess) = s.borrow_mut().as_mut() {
            sess.criteria_cache_enabled = enabled;
            if !enabled {
                sess.clear_criteria_cache();
            }
        }
    });
}

/// The cached histogram for one local range on the active sheet, built
/// once via `build` on first use. `None` when the cache is disabled, no
/// session is active, or `build` declines (no occupied-range session);
/// `build` runs outside any session borrow so it may use lookups and
/// occupied-range queries freely.
pub(crate) fn criteria_histogram_cached(
    start: CellRef,
    end: CellRef,
    build: impl FnOnce() -> Option<CriteriaHistogram>,
) -> Option<Rc<CriteriaHistogram>> {
    enum Lookup {
        Hit(Rc<CriteriaHistogram>),
        Miss((usize, u32, u32, u32, u32)),
        Disabled,
    }
    let key = match SESSION.with(|s| {
        let borrow = s.borrow();
        let Some(sess) = borrow.as_ref() else {
            return Lookup::Disabled;
        };
        if !sess.criteria_cache_enabled {
            return Lookup::Disabled;
        }
        let key = (
            sess.active_sheet,
            start.row.min(end.row),
            start.col.min(end.col),
            start.row.max(end.row),
            start.col.max(end.col),
        );
        match sess.criteria_cache.get(&key) {
            Some(hit) => Lookup::Hit(Rc::clone(hit)),
            None => Lookup::Miss(key),
        }
    }) {
        Lookup::Hit(hit) => return Some(hit),
        Lookup::Disabled => return None,
        Lookup::Miss(key) => key,
    };
    let histogram = Rc::new(build()?);
    let entry_bytes = histogram.estimated_bytes();
    if entry_bytes <= MAX_CRITERIA_CACHE_BYTES {
        SESSION.with(|s| {
            if let Some(sess) = s.borrow_mut().as_mut() {
                if sess.criteria_cache_enabled {
                    while (sess.criteria_cache_bytes + entry_bytes > MAX_CRITERIA_CACHE_BYTES
                        || sess.criteria_cache.len() >= MAX_CRITERIA_CACHE_ENTRIES)
                        && !sess.criteria_cache_order.is_empty()
                    {
                        if let Some(old_key) = sess.criteria_cache_order.pop_front() {
                            if let Some(old) = sess.criteria_cache.remove(&old_key) {
                                sess.criteria_cache_bytes = sess
                                    .criteria_cache_bytes
                                    .saturating_sub(old.estimated_bytes());
                            }
                        }
                    }
                    sess.criteria_cache.insert(key, Rc::clone(&histogram));
                    sess.criteria_cache_order.push_back(key);
                    sess.criteria_cache_bytes += entry_bytes;
                }
            }
        });
    }
    Some(histogram)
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
            sess.clear_criteria_cache();
        }
    });
}

pub(crate) fn range_area(start: CellRef, end: CellRef) -> usize {
    let rows = (start.row.max(end.row) - start.row.min(end.row)) as usize + 1;
    let cols = (start.col.max(end.col) - start.col.min(end.col)) as usize + 1;
    rows.saturating_mul(cols)
}
