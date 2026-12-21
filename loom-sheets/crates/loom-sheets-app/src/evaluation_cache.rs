use loom_sheets_core::{
    CellRef, ColorScaleRule, ConditionalVisualContext, DataBarRule, Sheet, Value,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

type VisualCacheEntry = (
    usize,
    Rc<HashMap<CellRef, Value>>,
    Vec<DataBarRule>,
    Vec<ColorScaleRule>,
    Rc<ConditionalVisualContext>,
);

type FittedColsEntry = (
    usize,
    Rc<HashMap<CellRef, Value>>,
    usize,
    BTreeMap<u32, f32>,
    BTreeSet<u32>,
    Rc<BTreeMap<u32, f32>>,
);

/// Calculated values for the active tab. Navigation can reuse them until an
/// edit tells the app to calculate again.
#[derive(Default)]
pub(crate) struct EvaluationCache {
    active_sheet: Option<usize>,
    values: Option<Rc<HashMap<CellRef, Value>>>,
    #[allow(dead_code)]
    visuals: Option<VisualCacheEntry>,
    fitted_cols: Option<FittedColsEntry>,
}

impl EvaluationCache {
    /// Return the last accepted worker values, or an empty projection while a
    /// calculation for this tab is still running. This path never evaluates.
    pub(crate) fn cached_or_empty(&mut self, active_sheet: usize) -> Rc<HashMap<CellRef, Value>> {
        if self.active_sheet == Some(active_sheet) {
            if let Some(values) = &self.values {
                return Rc::clone(values);
            }
        }
        self.set_values(active_sheet, HashMap::new())
    }

    /// Install calculated values returned by the workbook worker.
    pub(crate) fn set_values(
        &mut self,
        active_sheet: usize,
        values: HashMap<CellRef, Value>,
    ) -> Rc<HashMap<CellRef, Value>> {
        let values = Rc::new(values);
        self.active_sheet = Some(active_sheet);
        self.values = Some(Rc::clone(&values));
        self.fitted_cols = None;
        values
    }

    /// Return the saved values, calculating once when the cache is empty.
    pub(crate) fn get_or_calculate(
        &mut self,
        active_sheet: usize,
        calculate: impl FnOnce() -> HashMap<CellRef, Value>,
    ) -> Rc<HashMap<CellRef, Value>> {
        if self.active_sheet == Some(active_sheet) {
            if let Some(values) = &self.values {
                return Rc::clone(values);
            }
        }
        self.refresh(active_sheet, calculate)
    }

    /// Replace old values after a workbook edit.
    pub(crate) fn refresh(
        &mut self,
        active_sheet: usize,
        calculate: impl FnOnce() -> HashMap<CellRef, Value>,
    ) -> Rc<HashMap<CellRef, Value>> {
        let values = Rc::new(calculate());
        self.active_sheet = Some(active_sheet);
        self.values = Some(Rc::clone(&values));
        self.fitted_cols = None;
        values
    }

    /// Return cached conditional-format range bounds for `(active_sheet, values, rules)`.
    #[allow(dead_code)]
    pub(crate) fn conditional_visuals_for(
        &mut self,
        active_sheet: usize,
        sheet: &Sheet,
        values: &Rc<HashMap<CellRef, Value>>,
    ) -> Rc<ConditionalVisualContext> {
        if let Some((s_idx, cached_vals, bars, scales, ctx)) = &self.visuals {
            if *s_idx == active_sheet
                && Rc::ptr_eq(cached_vals, values)
                && *bars == sheet.annotations.data_bars
                && *scales == sheet.annotations.color_scales
            {
                return Rc::clone(ctx);
            }
        }
        let ctx = Rc::new(ConditionalVisualContext::from_sheet(sheet, values));
        self.visuals = Some((
            active_sheet,
            Rc::clone(values),
            sheet.annotations.data_bars.clone(),
            sheet.annotations.color_scales.clone(),
            Rc::clone(&ctx),
        ));
        ctx
    }

    #[allow(dead_code)]
    pub(crate) fn fitted_cols_for(
        &mut self,
        active_sheet: usize,
        sheet: &Sheet,
        values: &Rc<HashMap<CellRef, Value>>,
        compute: impl FnOnce() -> BTreeMap<u32, f32>,
    ) -> Rc<BTreeMap<u32, f32>> {
        if sheet.styles.is_empty() {
            return Rc::new(BTreeMap::new());
        }
        if let Some((s_idx, cached_vals, styles_len, col_widths, hidden_cols, cols)) =
            &self.fitted_cols
        {
            if *s_idx == active_sheet
                && Rc::ptr_eq(cached_vals, values)
                && *styles_len == sheet.styles.len()
                && *col_widths == sheet.col_widths
                && *hidden_cols == sheet.hidden_cols
            {
                return Rc::clone(cols);
            }
        }
        let cols = Rc::new(compute());
        self.fitted_cols = Some((
            active_sheet,
            Rc::clone(values),
            sheet.styles.len(),
            sheet.col_widths.clone(),
            sheet.hidden_cols.clone(),
            Rc::clone(&cols),
        ));
        cols
    }
}
