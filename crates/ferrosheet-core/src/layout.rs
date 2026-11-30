//! Column widths and row heights a file sets.

/// Widest column and tallest row taken from a file, in pixels at 100 %. Excel caps
/// columns at 255 characters and rows at 409 points; anything beyond is a broken value.
const MAX_W: f32 = 1800.0;
const MAX_H: f32 = 550.0;
/// Columns a range in the file may reach (Excel's last column is XFD).
pub(crate) const MAX_COLS: u32 = 16_384;

/// Column widths and row heights a file sets, in pixels at 100 % zoom as the program
/// that wrote it shows them (96 dpi). Columns and rows left at the file's default size,
/// and hidden ones, are not listed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// First column, last column, width; sorted, not overlapping.
    pub cols: Vec<(u32, u32, f32)>,
    /// Row and height, sorted by row.
    pub rows: Vec<(u32, f32)>,
}

impl Layout {
    pub fn is_empty(&self) -> bool {
        self.cols.is_empty() && self.rows.is_empty()
    }

    /// The width of column `c`, if the file sets one.
    pub fn col_width(&self, c: u32) -> Option<f32> {
        let i = self.cols.partition_point(|&(_, last, _)| last < c);
        self.cols
            .get(i)
            .filter(|&&(first, _, _)| first <= c)
            .map(|&(_, _, w)| w)
    }

    /// The height of row `r`, if the file sets one.
    pub fn row_height(&self, r: u32) -> Option<f32> {
        self.rows
            .binary_search_by_key(&r, |&(row, _)| row)
            .ok()
            .map(|i| self.rows[i].1)
    }

    /// Adds columns `first..=last` (0-based) of width `px`; invalid values are dropped.
    pub(crate) fn push_cols(&mut self, first: u32, last: u32, px: f64) {
        if first <= last && first < MAX_COLS && px.is_finite() && px >= 1.0 {
            let last = last.min(MAX_COLS - 1);
            self.cols.push((first, last, (px as f32).min(MAX_W)));
        }
    }

    /// Adds row `r` (0-based) of height `px`; invalid values are dropped.
    pub(crate) fn push_row(&mut self, r: u32, px: f64) {
        if px.is_finite() && px >= 1.0 {
            self.rows.push((r, (px as f32).min(MAX_H)));
        }
    }

    /// Sorts the entries and drops duplicates and overlaps (the first one wins), so
    /// lookups can search.
    pub(crate) fn finish(mut self) -> Layout {
        self.cols.sort_by_key(|&(first, _, _)| first);
        let mut cols: Vec<(u32, u32, f32)> = Vec::with_capacity(self.cols.len());
        for (first, last, w) in self.cols {
            let first = match cols.last() {
                Some(&(_, prev, _)) if prev >= last => continue,
                Some(&(_, prev, _)) if prev >= first => prev + 1,
                _ => first,
            };
            cols.push((first, last, w));
        }
        self.cols = cols;
        self.rows.sort_by_key(|&(r, _)| r);
        self.rows.dedup_by_key(|&mut (r, _)| r);
        self
    }

    /// Leaves out rows from `rows` on (the file may size rows below its data).
    pub(crate) fn clip_rows(mut self, rows: u32) -> Layout {
        let n = self.rows.partition_point(|&(r, _)| r < rows);
        self.rows.truncate(n);
        self
    }
}

/// Pixels of an Excel column width, given in characters of the default font's widest
/// digit (7 pixels for Calibri 11, the default since Excel 2007).
pub(crate) fn chars_to_px(chars: f64) -> f64 {
    (chars * 7.0).round()
}

/// Pixels of a length in points.
pub(crate) fn points_to_px(pt: f64) -> f64 {
    pt * 96.0 / 72.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_find_ranges_and_rows() {
        let mut l = Layout::default();
        l.push_cols(4, 6, 50.0);
        l.push_cols(0, 0, 210.0);
        l.push_row(9, 40.0);
        l.push_row(2, 30.0);
        let l = l.finish();
        assert_eq!(l.col_width(0), Some(210.0));
        assert_eq!(l.col_width(1), None);
        assert_eq!(l.col_width(5), Some(50.0));
        assert_eq!(l.col_width(7), None);
        assert_eq!(l.row_height(2), Some(30.0));
        assert_eq!(l.row_height(3), None);
        assert_eq!(l.clip_rows(5).rows, [(2, 30.0)]);
    }

    #[test]
    fn broken_values_are_dropped_or_capped() {
        let mut l = Layout::default();
        l.push_cols(3, 1, 50.0); // reversed
        l.push_cols(0, u32::MAX, f64::NAN);
        l.push_cols(0, 0, 0.0); // hidden
        l.push_cols(1, u32::MAX, 1e9);
        l.push_cols(2, 4, 60.0); // overlaps the one before
        l.push_row(0, -3.0);
        l.push_row(1, f64::INFINITY);
        l.push_row(2, 1e6);
        l.push_row(2, 20.0); // duplicate
        let l = l.finish();
        assert_eq!(l.cols, [(1, MAX_COLS - 1, MAX_W)]);
        assert_eq!(l.rows, [(2, MAX_H)]);
    }

    #[test]
    fn units() {
        assert_eq!(chars_to_px(9.140625), 64.0); // Excel's default column
        assert_eq!(points_to_px(15.0), 20.0); // Excel's default row
    }
}
