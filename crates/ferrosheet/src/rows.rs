//! Row geometry with individually resized rows.
//!
//! Sheets can have a million rows, so heights are not stored per row: all rows share the
//! default height and only rows the user resized are kept in a sorted map. Lookups walk
//! that map, which stays tiny in practice.

use std::collections::{BTreeMap, BTreeSet};

pub const ROW_H: f32 = 22.0;
pub const MIN_ROW_H: f32 = 8.0;

pub struct RowHeights {
    custom: BTreeMap<u32, f32>,
    hidden: BTreeSet<u32>,
    /// `hidden` as a sorted list, so counting hidden rows above a row is a binary search.
    hidden_sorted: Vec<u32>,
    /// Height of a row nobody resized; `ROW_H` at 100 % zoom.
    base: f32,
}

impl Default for RowHeights {
    fn default() -> Self {
        RowHeights {
            custom: BTreeMap::new(),
            hidden: BTreeSet::new(),
            hidden_sorted: Vec::new(),
            base: ROW_H,
        }
    }
}

impl RowHeights {
    pub fn base(&self) -> f32 {
        self.base
    }

    /// Scales every row by `f` (zooming).
    pub fn rescale(&mut self, f: f32) {
        self.base *= f;
        for h in self.custom.values_mut() {
            *h *= f;
        }
    }

    pub fn is_hidden(&self, r: u32) -> bool {
        self.hidden.contains(&r)
    }

    pub fn has_hidden(&self) -> bool {
        !self.hidden.is_empty()
    }

    pub fn hidden(&self) -> &BTreeSet<u32> {
        &self.hidden
    }

    pub fn set_hidden(&mut self, hidden: BTreeSet<u32>) {
        self.hidden_sorted = hidden.iter().copied().collect();
        self.hidden = hidden;
    }

    /// Moves from `start` by `delta` visible rows (skipping hidden rows), clamped to `0..max_rows`.
    pub fn step_visible(&self, start: u32, delta: i64, max_rows: u32) -> u32 {
        let last = max_rows.saturating_sub(1);
        if self.hidden.is_empty() || delta == 0 {
            return (i64::from(start) + delta).clamp(0, i64::from(last)) as u32;
        }
        let mut r = start.min(last);
        if delta > 0 {
            let mut left = delta;
            while left > 0 && r < last {
                r += 1;
                if !self.hidden.contains(&r) {
                    left -= 1;
                }
            }
            // If we hit `last` on a hidden row, step back to the last visible row.
            while self.hidden.contains(&r) && r > start {
                r -= 1;
            }
        } else {
            let mut left = -delta;
            while left > 0 && r > 0 {
                r -= 1;
                if !self.hidden.contains(&r) {
                    left -= 1;
                }
            }
            while self.hidden.contains(&r) && r < start {
                r += 1;
            }
        }
        r
    }

    pub fn height(&self, r: u32) -> f32 {
        if self.hidden.contains(&r) {
            return 0.0;
        }
        self.custom.get(&r).copied().unwrap_or(self.base)
    }

    pub fn set(&mut self, r: u32, h: f32) {
        let h = h.max(MIN_ROW_H);
        if (h - self.base).abs() < 0.5 {
            self.custom.remove(&r);
        } else {
            self.custom.insert(r, h);
        }
    }

    /// `count` rows were inserted before row `at`: resized rows below move down. `restore`
    /// gives heights for the new rows (offset from `at`), e.g. when a deletion is undone.
    pub fn insert(&mut self, at: u32, count: u32, restore: &[(u32, f32)]) {
        let below = self.custom.split_off(&at);
        for (r, h) in below {
            self.custom.insert(r.saturating_add(count), h);
        }
        for &(off, h) in restore.iter().filter(|(off, _)| *off < count) {
            self.custom.insert(at + off, h);
        }
    }

    /// `count` rows from `at` were deleted: resized rows below move up. Returns the
    /// heights of the deleted rows that were resized (offset from `at`).
    pub fn delete(&mut self, at: u32, count: u32) -> Vec<(u32, f32)> {
        let mut gone = self.custom.split_off(&at);
        let below = gone.split_off(&at.saturating_add(count));
        for (r, h) in below {
            self.custom.insert(r - count, h);
        }
        gone.into_iter().map(|(r, h)| (r - at, h)).collect()
    }

    /// Distance from the top of the sheet to the top of row `r`. A filter can hide most
    /// of a million rows, so hidden rows are counted by binary search, not walked.
    pub fn top(&self, r: u32) -> f32 {
        let custom_delta: f32 = self
            .custom
            .range(..r)
            .filter(|(k, _)| !self.hidden.contains(k))
            .map(|(_, h)| h - self.base)
            .sum();
        let hidden_count = self.hidden_sorted.partition_point(|&h| h < r) as f32;
        r as f32 * self.base + custom_delta - hidden_count * self.base
    }

    /// Row that contains the vertical position `y` (clamped to the first visible row).
    pub fn row_at(&self, y: f32) -> u32 {
        let y = y.max(0.0);
        if self.hidden_sorted.is_empty() {
            return self.row_at_shown(y);
        }
        // `top` never decreases, and a hidden row shares its top with the next visible
        // row, so the last row starting at or above `y` is the visible one containing it.
        let mut hi: u32 = 1;
        while hi < u32::MAX / 2 && self.top(hi) <= y {
            hi *= 2;
        }
        let (mut lo, mut hi) = (0u32, hi);
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if self.top(mid) <= y {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// [`Self::row_at`] without hidden rows: walks the few resized rows.
    fn row_at_shown(&self, y: f32) -> u32 {
        let mut extra = 0.0;
        for (&k, &h) in &self.custom {
            let k_top = k as f32 * self.base + extra;
            if y < k_top {
                break;
            }
            if y < k_top + h {
                return k;
            }
            extra += h - self.base;
        }
        ((y - extra) / self.base) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_rows() {
        let rh = RowHeights::default();
        assert_eq!(rh.top(3), 3.0 * ROW_H);
        assert_eq!(rh.row_at(0.0), 0);
        assert_eq!(rh.row_at(ROW_H * 2.5), 2);
        assert_eq!(rh.row_at(-5.0), 0);
    }

    #[test]
    fn resized_row_shifts_rows_below() {
        let mut rh = RowHeights::default();
        rh.set(2, 60.0);
        assert_eq!(rh.height(2), 60.0);
        assert_eq!(rh.top(2), 2.0 * ROW_H);
        assert_eq!(rh.top(3), 2.0 * ROW_H + 60.0);
        assert_eq!(rh.row_at(2.0 * ROW_H + 59.0), 2);
        assert_eq!(rh.row_at(2.0 * ROW_H + 60.0), 3);
        assert_eq!(rh.row_at(2.0 * ROW_H - 1.0), 1);
    }

    #[test]
    fn several_resized_rows() {
        let mut rh = RowHeights::default();
        rh.set(1, 10.0);
        rh.set(4, 50.0);
        // rows 0..5: 22, 10, 22, 22, 50
        assert_eq!(rh.top(5), 22.0 + 10.0 + 22.0 + 22.0 + 50.0);
        assert_eq!(rh.row_at(22.0 + 5.0), 1);
        assert_eq!(rh.row_at(22.0 + 10.0 + 22.0 + 22.0 + 49.0), 4);
        assert_eq!(rh.row_at(rh.top(5) + 1.0), 5);
    }

    #[test]
    fn rows_move_with_insert_and_delete() {
        let mut rh = RowHeights::default();
        rh.set(1, 10.0);
        rh.set(4, 50.0);
        rh.set(5, 60.0);
        rh.insert(2, 3, &[]);
        assert_eq!(rh.height(1), 10.0);
        assert_eq!(rh.height(4), ROW_H);
        assert_eq!(rh.height(7), 50.0);
        assert_eq!(rh.height(8), 60.0);
        let gone = rh.delete(7, 1);
        assert_eq!(gone, vec![(0, 50.0)]);
        assert_eq!(rh.height(7), 60.0);
        // Undoing the deletion brings the height back
        rh.insert(7, 1, &gone);
        assert_eq!(rh.height(7), 50.0);
        assert_eq!(rh.height(8), 60.0);
    }

    #[test]
    fn hidden_rows_have_zero_height_and_are_skipped_by_row_at() {
        let mut rh = RowHeights::default();
        rh.set(1, 50.0);
        rh.set_hidden(BTreeSet::from([1, 2]));
        assert_eq!(rh.height(0), ROW_H);
        assert_eq!(rh.height(1), 0.0);
        assert_eq!(rh.height(2), 0.0);
        assert_eq!(rh.height(3), ROW_H);
        assert_eq!(rh.top(0), 0.0);
        assert_eq!(rh.top(1), ROW_H);
        assert_eq!(rh.top(3), ROW_H);
        assert_eq!(rh.top(4), 2.0 * ROW_H);
        assert_eq!(rh.row_at(0.0), 0);
        assert_eq!(rh.row_at(ROW_H), 3);
        assert_eq!(rh.row_at(ROW_H + 5.0), 3);
        assert_eq!(rh.step_visible(0, 1, 10), 3);
        assert_eq!(rh.step_visible(3, -1, 10), 0);
        assert_eq!(rh.row_at(2.0 * ROW_H), 4);
        // Unhiding restores custom height
        rh.set_hidden(BTreeSet::new());
        assert_eq!(rh.height(1), 50.0);
    }

    #[test]
    fn default_height_and_minimum() {
        let mut rh = RowHeights::default();
        rh.set(0, 60.0);
        rh.set(0, ROW_H);
        assert!(rh.custom.is_empty());
        rh.set(1, 1.0);
        assert_eq!(rh.height(1), MIN_ROW_H);
    }

    /// A filter on a million-row sheet hides most rows; the grid asks for row positions
    /// for every painted cell, so these lookups must not walk all hidden rows.
    #[test]
    fn many_hidden_rows_stay_fast_and_correct() {
        let mut rh = RowHeights::default();
        rh.set(10, 50.0);
        rh.set_hidden((1..1_000_000).filter(|r| r % 2 == 1).collect());
        // Rows 0, 2, 4, … are visible: row 2k starts at k rows, plus the resized row 10.
        assert_eq!(rh.top(4), 2.0 * ROW_H);
        assert_eq!(rh.top(12), 6.0 * ROW_H + (50.0 - ROW_H));
        assert_eq!(rh.row_at(2.0 * ROW_H + 1.0), 4);
        assert_eq!(rh.row_at(5.0 * ROW_H + 10.0), 10);
        let start = std::time::Instant::now();
        for i in 0..20_000 {
            let r = rh.row_at(rh.top(999_000 + i % 40));
            assert!(!rh.is_hidden(r));
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }
}
