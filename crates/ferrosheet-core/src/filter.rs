//! AutoFilter: filter rows of a table region by distinct column values.

use std::collections::{BTreeMap, BTreeSet};

use crate::{CellPos, Selection, Sheet};

/// Active AutoFilter on a sheet: header is the top row of `area`, and `columns`
/// maps each filtered column to the set of allowed display values (`""` = empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoFilter {
    /// Table range, header row included.
    pub area: Selection,
    /// Per column index: allowed display values. Columns not in the map are unfiltered.
    pub columns: BTreeMap<u32, BTreeSet<String>>,
}

impl AutoFilter {
    /// Creates an unfiltered AutoFilter over `area`.
    pub fn new(area: Selection) -> AutoFilter {
        AutoFilter {
            area,
            columns: BTreeMap::new(),
        }
    }

    /// Creates an AutoFilter for the region around `sel` (same region rule as sorting).
    pub fn from_selection(sheet: &Sheet, sel: &Selection) -> AutoFilter {
        let single = sel.cell_count() == 1;
        let area = if single {
            sheet.region(sel.cursor)
        } else {
            let (tl, br) = sel.bounds();
            let last = sheet.rows.max(1) - 1;
            Selection {
                anchor: tl,
                cursor: CellPos::new(br.row.min(last).max(tl.row), br.col),
            }
        };
        AutoFilter::new(area)
    }

    pub fn header_row(&self) -> u32 {
        self.area.bounds().0.row
    }

    pub fn col_range(&self) -> (u32, u32) {
        let (tl, br) = self.area.bounds();
        (tl.col, br.col)
    }

    /// Inclusive range of data rows (below the header), or `None` if the area has only one row.
    pub fn data_rows(&self) -> Option<(u32, u32)> {
        let (tl, br) = self.area.bounds();
        (br.row > tl.row).then_some((tl.row + 1, br.row))
    }

    pub fn is_col_filtered(&self, col: u32) -> bool {
        self.columns.contains_key(&col)
    }

    pub fn is_active(&self) -> bool {
        !self.columns.is_empty()
    }

    /// Sets the allowed values for `col`. If `allowed` contains every distinct value in
    /// `col`, the column filter is cleared instead.
    pub fn set_column(&mut self, sheet: &Sheet, col: u32, allowed: BTreeSet<String>) {
        let all: BTreeSet<String> = self
            .distinct_values(sheet, col)
            .into_iter()
            .map(|(v, _)| v)
            .collect();
        if allowed == all {
            self.columns.remove(&col);
        } else {
            self.columns.insert(col, allowed);
        }
    }

    pub fn clear_column(&mut self, col: u32) {
        self.columns.remove(&col);
    }

    pub fn clear_all(&mut self) {
        self.columns.clear();
    }

    /// Distinct display values in `col` across the data rows, with occurrence counts.
    /// Sorted case-insensitively, with empty (`""`) last.
    pub fn distinct_values(&self, sheet: &Sheet, col: u32) -> Vec<(String, usize)> {
        let Some((r0, r1)) = self.data_rows() else {
            return Vec::new();
        };
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for r in r0..=r1 {
            let text = sheet.display(r, col).into_owned();
            *counts.entry(text).or_insert(0) += 1;
        }
        let mut out: Vec<(String, usize)> = counts.into_iter().collect();
        out.sort_by(|(a, _), (b, _)| match (a.is_empty(), b.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => a
                .to_lowercase()
                .cmp(&b.to_lowercase())
                .then_with(|| a.cmp(b)),
        });
        out
    }

    /// Set of data row indices that are hidden by the active column filters (AND).
    pub fn hidden_rows(&self, sheet: &Sheet) -> BTreeSet<u32> {
        let mut hidden = BTreeSet::new();
        if self.columns.is_empty() {
            return hidden;
        }
        let Some((r0, r1)) = self.data_rows() else {
            return hidden;
        };
        for r in r0..=r1 {
            let passes = self.columns.iter().all(|(&col, allowed)| {
                let text = sheet.display(r, col);
                allowed.contains(text.as_ref())
            });
            if !passes {
                hidden.insert(r);
            }
        }
        hidden
    }

    /// `(visible_data_rows, total_data_rows)` in the filtered range.
    pub fn visible_count(&self, sheet: &Sheet) -> (usize, usize) {
        let Some((r0, r1)) = self.data_rows() else {
            return (0, 0);
        };
        let total = (r1 - r0 + 1) as usize;
        let hidden = self.hidden_rows(sheet).len();
        (total.saturating_sub(hidden), total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CellValue, Locale};

    fn t(s: &str) -> CellValue {
        CellValue::Text(s.into())
    }

    fn n(x: f64) -> CellValue {
        CellValue::Number(x)
    }

    fn sample_sheet() -> Sheet {
        // City | Status | Amount
        let cells = vec![
            t("City"),
            t("Status"),
            t("Amount"),
            t("Berlin"),
            t("Open"),
            n(10.0),
            t("Hamburg"),
            t("Done"),
            n(20.0),
            t("Berlin"),
            t("Done"),
            n(30.0),
            CellValue::Empty,
            t("Open"),
            n(40.0),
        ];
        Sheet::from_cells("S".into(), 5, 3, cells, Locale::Invariant)
    }

    #[test]
    fn distinct_values_are_sorted_with_empty_last() {
        let s = sample_sheet();
        let f = AutoFilter::from_selection(&s, &Selection::single(CellPos::new(1, 0)));
        assert_eq!(
            f.distinct_values(&s, 0),
            vec![
                ("Berlin".to_owned(), 2),
                ("Hamburg".to_owned(), 1),
                (String::new(), 1),
            ]
        );
    }

    #[test]
    fn filters_across_columns_combine_with_and() {
        let s = sample_sheet();
        let mut f = AutoFilter::from_selection(&s, &Selection::single(CellPos::new(1, 0)));
        f.set_column(&s, 0, BTreeSet::from(["Berlin".to_owned()]));
        assert_eq!(f.hidden_rows(&s), BTreeSet::from([2, 4]));
        assert_eq!(f.visible_count(&s), (2, 4));

        // Add second column filter: Status == "Done"
        f.set_column(&s, 1, BTreeSet::from(["Done".to_owned()]));
        assert_eq!(f.hidden_rows(&s), BTreeSet::from([1, 2, 4]));
        assert_eq!(f.visible_count(&s), (1, 4));

        // Selecting all values clears the column filter.
        f.set_column(
            &s,
            0,
            BTreeSet::from(["Berlin".to_owned(), "Hamburg".to_owned(), String::new()]),
        );
        assert!(!f.is_col_filtered(0));
        assert!(f.is_col_filtered(1));
        assert_eq!(f.hidden_rows(&s), BTreeSet::from([1, 4]));
    }
}
