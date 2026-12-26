//! AutoFilter: filter rows of a table region by distinct column values.

use std::collections::{BTreeMap, BTreeSet};

use crate::{CellPos, Lines, Selection, Sheet};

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

    /// Follows `count` rows or columns inserted or deleted at `at`, like a cell range in a
    /// formula: the range moves, grows or shrinks, and filtered columns keep their filter.
    /// Returns `false` when the filter is gone (its header row or all its columns deleted).
    pub fn shift_lines(&mut self, lines: Lines, insert: bool, at: u32, count: u32) -> bool {
        let (tl, br) = self.area.bounds();
        match lines {
            Lines::Rows => {
                if !insert && (at..at.saturating_add(count)).contains(&tl.row) {
                    return false;
                }
                let Some((r0, r1)) = shift_range(tl.row, br.row, insert, at, count) else {
                    return false;
                };
                self.area = Selection {
                    anchor: CellPos::new(r0, tl.col),
                    cursor: CellPos::new(r1, br.col),
                };
            }
            Lines::Cols => {
                let Some((c0, c1)) = shift_range(tl.col, br.col, insert, at, count) else {
                    return false;
                };
                self.area = Selection {
                    anchor: CellPos::new(tl.row, c0),
                    cursor: CellPos::new(br.row, c1),
                };
                let end = at.saturating_add(count);
                self.columns = std::mem::take(&mut self.columns)
                    .into_iter()
                    .filter_map(|(c, allowed)| {
                        let c = match (insert, c >= at, c >= end) {
                            (true, true, _) => c.saturating_add(count),
                            (false, true, false) => return None,
                            (false, true, true) => c - count,
                            _ => c,
                        };
                        Some((c, allowed))
                    })
                    .collect();
            }
        }
        true
    }

    pub fn clear_column(&mut self, col: u32) {
        self.columns.remove(&col);
    }

    pub fn clear_all(&mut self) {
        self.columns.clear();
    }

    /// Excel stores the allowed values as they are shown, other programs (and ferrosheet up
    /// to 0.14) without the number format. Turns the latter into what `sheet` shows.
    pub(crate) fn use_display(&mut self, sheet: &Sheet) {
        let Some((r0, r1)) = self.data_rows() else {
            return;
        };
        let last = r1.min(sheet.rows.saturating_sub(1));
        for (&col, allowed) in &mut self.columns {
            let mut shown = BTreeSet::new();
            for r in r0..=last {
                let plain = sheet.plain(r, col);
                let text = sheet.display(r, col);
                if text != plain && allowed.contains(plain.as_ref()) {
                    shown.insert(text.into_owned());
                }
            }
            allowed.append(&mut shown);
        }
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

/// The lines `lo..=hi` after `count` lines were inserted or deleted at `at`; `None` when
/// all of them were deleted.
pub(crate) fn shift_range(
    lo: u32,
    hi: u32,
    insert: bool,
    at: u32,
    count: u32,
) -> Option<(u32, u32)> {
    if insert {
        return Some(if at <= lo {
            (lo.saturating_add(count), hi.saturating_add(count))
        } else if at <= hi {
            (lo, hi.saturating_add(count))
        } else {
            (lo, hi)
        });
    }
    let end = at.saturating_add(count);
    let gone = end.min(hi + 1).saturating_sub(at.max(lo));
    let kept = (hi - lo + 1) - gone;
    if kept == 0 {
        return None;
    }
    let lo2 = if lo < at {
        lo
    } else if lo >= end {
        lo - count
    } else {
        at
    };
    Some((lo2, lo2 + kept - 1))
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

    fn range(f: &AutoFilter) -> (u32, u32, u32, u32) {
        let (tl, br) = f.area.bounds();
        (tl.row, tl.col, br.row, br.col)
    }

    #[test]
    fn filter_range_follows_inserted_and_deleted_rows() {
        let s = sample_sheet();
        let mut f = AutoFilter::from_selection(&s, &Selection::single(CellPos::new(1, 0)));
        assert_eq!(range(&f), (0, 0, 4, 2));
        // Rows above the table push it down, rows inside make it longer.
        assert!(f.shift_lines(Lines::Rows, true, 0, 2));
        assert_eq!(range(&f), (2, 0, 6, 2));
        assert!(f.shift_lines(Lines::Rows, true, 4, 1));
        assert_eq!(range(&f), (2, 0, 7, 2));
        // Rows below the table leave it alone.
        assert!(f.shift_lines(Lines::Rows, true, 8, 3));
        assert_eq!(range(&f), (2, 0, 7, 2));
        // Deleting data rows shrinks it, deleting rows above moves it up.
        assert!(f.shift_lines(Lines::Rows, false, 6, 5));
        assert_eq!(range(&f), (2, 0, 5, 2));
        assert!(f.shift_lines(Lines::Rows, false, 0, 2));
        assert_eq!(range(&f), (0, 0, 3, 2));
        // Deleting the header row removes the filter.
        assert!(!f.shift_lines(Lines::Rows, false, 0, 1));
    }

    #[test]
    fn filtered_columns_move_with_inserted_and_deleted_columns() {
        let s = sample_sheet();
        let mut f = AutoFilter::from_selection(&s, &Selection::single(CellPos::new(1, 0)));
        f.set_column(&s, 1, BTreeSet::from(["Done".to_owned()]));
        f.set_column(&s, 2, BTreeSet::from(["10".to_owned()]));
        assert!(f.shift_lines(Lines::Cols, true, 1, 2));
        assert_eq!(range(&f), (0, 0, 4, 4));
        assert_eq!(f.columns.keys().copied().collect::<Vec<_>>(), [3, 4]);
        // Deleting a filtered column drops its filter, the one right of it moves left.
        assert!(f.shift_lines(Lines::Cols, false, 3, 1));
        assert_eq!(range(&f), (0, 0, 4, 3));
        assert_eq!(f.columns.keys().copied().collect::<Vec<_>>(), [3]);
        assert_eq!(f.columns[&3], BTreeSet::from(["10".to_owned()]));
        // Deleting every column removes the filter.
        assert!(!f.shift_lines(Lines::Cols, false, 0, 10));
    }
}
