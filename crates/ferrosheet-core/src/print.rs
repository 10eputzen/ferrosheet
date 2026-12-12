//! Splits a range of a sheet into printed pages: positioned fills, cell frames and
//! text in points, ready for a PDF writer. Knows nothing about fonts or PDF.

use std::ops::Range;

use crate::{CellPos, CellValue, HAlign, Sheet};

/// A4 portrait in points.
pub const A4: (f32, f32) = (595.28, 841.89);
/// Excel's "normal" margins: 0.7 in left and right, 0.75 in top and bottom.
const MARGIN_X: f32 = 50.4;
const MARGIN_Y: f32 = 54.0;
/// Font size of cells without one, in points.
pub const DEFAULT_SIZE: f32 = 11.0;
/// More pages than this are refused: nobody prints them, and writing them takes long.
pub const MAX_PAGES: usize = 2000;
const ERROR_COLOR: [u8; 3] = [192, 0, 0];

/// How a sheet is printed, as far as the file says: paper, orientation, margins and
/// scaling. The print area is applied by the caller, which picks the range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSetup {
    /// Paper size in points, portrait.
    pub paper: (f32, f32),
    pub landscape: bool,
    /// Left, right, top and bottom margin in points.
    pub margins: [f32; 4],
    /// Zoom, 1.0 = 100 %.
    pub scale: f32,
    /// Shrink to this many pages wide and tall; 0 = as many as needed. Wins over `scale`.
    pub fit: Option<(u32, u32)>,
}

impl Default for PageSetup {
    fn default() -> Self {
        PageSetup {
            paper: A4,
            landscape: false,
            margins: [MARGIN_X, MARGIN_X, MARGIN_Y, MARGIN_Y],
            scale: 1.0,
            fit: None,
        }
    }
}

impl PageSetup {
    /// Page width and height in points, after orientation.
    pub fn size(&self) -> (f32, f32) {
        let (w, h) = self.paper;
        if self.landscape { (h, w) } else { (w, h) }
    }

    /// Room for cells on a page in points, never below 72 pt (one inch) per side.
    fn room(&self) -> (f32, f32) {
        let (w, h) = self.size();
        let [l, r, t, b] = self.margins;
        ((w - l - r).max(72.0), (h - t - b).max(72.0))
    }

    /// The zoom that fits columns of total width `total_w` and rows of `total_h`.
    fn zoom(&self, total_w: f32, total_h: f32) -> f32 {
        let (room_w, room_h) = self.room();
        let z = match self.fit {
            Some((wide, tall)) => {
                let fit = |pages: u32, total: f32, room: f32| {
                    if pages == 0 || total <= 0.0 {
                        1.0
                    } else {
                        room * pages as f32 / total
                    }
                };
                // like Excel, fitting only ever shrinks
                fit(wide, total_w, room_w)
                    .min(fit(tall, total_h, room_h))
                    .min(1.0)
            }
            None => self.scale,
        };
        // Excel allows 10 % to 400 %
        if z.is_finite() {
            z.clamp(0.1, 4.0)
        } else {
            1.0
        }
    }
}

/// A rectangle on the page in points, y downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// Text of one cell, to be clipped to `rect`.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub rect: Rect,
    /// One entry per line; several only when the row is tall enough to show them.
    pub lines: Vec<String>,
    /// Font size in points.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: [u8; 3],
    pub align: HAlign,
}

/// One printed page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// The cells it shows: rows and columns of the sheet.
    pub rows: Range<u32>,
    pub cols: Range<u32>,
    /// Where the cells go; everything below is clipped to it.
    pub area: Rect,
    /// Page width and height in points.
    pub size: (f32, f32),
    pub fills: Vec<(Rect, [u8; 3])>,
    /// Grid lines around cells and merged ranges.
    pub frames: Vec<Rect>,
    pub texts: Vec<Text>,
}

/// The pages a range would need is over [`MAX_PAGES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooManyPages(pub usize);

/// Lays out the cells from `first` to `last` (inclusive) on pages as the sheet's
/// [`PageSetup`] says (A4 portrait when the file says nothing).
/// `widths` and `heights` give the size of each column and row of the range in points.
/// Pages go left to right, then top to bottom. A column or row bigger than a page is
/// cut to the page.
pub fn paginate(
    sheet: &Sheet,
    first: CellPos,
    last: CellPos,
    widths: &[f32],
    heights: &[f32],
) -> Result<Vec<Page>, TooManyPages> {
    let setup = sheet.page_setup();
    let ncols = (last.col + 1).saturating_sub(first.col) as usize;
    let nrows = (last.row + 1).saturating_sub(first.row) as usize;
    let size = |sizes: &[f32], i: usize, avail: f32| {
        let s = sizes.get(i).copied().unwrap_or(0.0);
        if s.is_finite() {
            s.clamp(0.0, avail)
        } else {
            0.0
        }
    };
    let total = |sizes: &[f32], n: usize| (0..n).map(|i| size(sizes, i, f32::MAX)).sum();
    let zoom = setup.zoom(total(widths, ncols), total(heights, nrows));
    // lay out unscaled: the room on a page grows as the zoom shrinks
    let (room_w, room_h) = setup.room();
    let (avail_w, avail_h) = (room_w / zoom, room_h / zoom);
    let widths: Vec<f32> = (0..ncols).map(|i| size(widths, i, avail_w)).collect();
    let heights: Vec<f32> = (0..nrows).map(|i| size(heights, i, avail_h)).collect();
    let col_bands = bands(&widths, avail_w);
    let row_bands = bands(&heights, avail_h);
    let count = col_bands.len() * row_bands.len();
    if count > MAX_PAGES {
        return Err(TooManyPages(count));
    }
    // offsets of each line from the start of the range
    let xs = offsets(&widths);
    let ys = offsets(&heights);
    let mut pages = Vec::with_capacity(count);
    for rb in &row_bands {
        for cb in &col_bands {
            let page = Band {
                sheet,
                first,
                last,
                xs: &xs,
                ys: &ys,
                start: (xs[cb.start], ys[rb.start]),
                origin: (setup.margins[0], setup.margins[2]),
                zoom,
                size: setup.size(),
                rows: rb.start as u32 + first.row..rb.end as u32 + first.row,
                cols: cb.start as u32 + first.col..cb.end as u32 + first.col,
            }
            .page();
            pages.push(page);
        }
    }
    Ok(pages)
}

/// Splits lines of the given sizes into runs that fit `avail`; each run holds at least
/// one line.
fn bands(sizes: &[f32], avail: f32) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut used = 0.0;
    for (i, &s) in sizes.iter().enumerate() {
        if i > start && used + s > avail + 0.01 {
            out.push(start..i);
            start = i;
            used = 0.0;
        }
        used += s;
    }
    if start < sizes.len() {
        out.push(start..sizes.len());
    }
    out
}

/// Running sums: `out[i]` is where line `i` starts, `out[len]` the total.
fn offsets(sizes: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(sizes.len() + 1);
    let mut at = 0.0;
    out.push(at);
    for s in sizes {
        at += s;
        out.push(at);
    }
    out
}

/// One page's share of the range.
struct Band<'a> {
    sheet: &'a Sheet,
    first: CellPos,
    last: CellPos,
    xs: &'a [f32],
    ys: &'a [f32],
    /// Offset of the page's first column and row from the start of the range.
    start: (f32, f32),
    /// Top left corner of the cells on the page (left and top margin).
    origin: (f32, f32),
    zoom: f32,
    size: (f32, f32),
    rows: Range<u32>,
    cols: Range<u32>,
}

impl Band<'_> {
    /// Page rectangle of the cells from `a` to `b`, which must lie in the range.
    fn rect(&self, a: CellPos, b: CellPos) -> Rect {
        let (c0, c1) = (
            (a.col - self.first.col) as usize,
            (b.col - self.first.col) as usize,
        );
        let (r0, r1) = (
            (a.row - self.first.row) as usize,
            (b.row - self.first.row) as usize,
        );
        let z = self.zoom;
        Rect {
            x: self.origin.0 + (self.xs[c0] - self.start.0) * z,
            y: self.origin.1 + (self.ys[r0] - self.start.1) * z,
            w: (self.xs[c1 + 1] - self.xs[c0]) * z,
            h: (self.ys[r1 + 1] - self.ys[r0]) * z,
        }
    }

    fn page(&self) -> Page {
        let sheet = self.sheet;
        let tl = CellPos::new(self.rows.start, self.cols.start);
        let br = CellPos::new(self.rows.end - 1, self.cols.end - 1);
        let mut page = Page {
            rows: self.rows.clone(),
            cols: self.cols.clone(),
            area: self.rect(tl, br),
            size: self.size,
            ..Default::default()
        };
        // merged ranges touching this page, cut to the printed range
        let merges: Vec<(CellPos, CellPos)> = sheet
            .merges()
            .iter()
            .filter(|(a, b)| {
                a.row < self.rows.end
                    && b.row >= self.rows.start
                    && a.col < self.cols.end
                    && b.col >= self.cols.start
            })
            .map(|&(a, b)| {
                let a = CellPos::new(a.row.max(self.first.row), a.col.max(self.first.col));
                let b = CellPos::new(b.row.min(self.last.row), b.col.min(self.last.col));
                (a, b)
            })
            .collect();
        let in_merge = |r: u32, c: u32| {
            merges
                .iter()
                .any(|(a, b)| (a.row..=b.row).contains(&r) && (a.col..=b.col).contains(&c))
        };
        for r in self.rows.clone() {
            for c in self.cols.clone() {
                if in_merge(r, c) {
                    continue;
                }
                let at = CellPos::new(r, c);
                self.cell_at(&mut page, at, self.rect(at, at));
            }
        }
        for &(a, b) in &merges {
            // text and fill come from the merge's own top-left cell, even when that one
            // lies outside the printed range
            let (orig, _) = sheet.merged(a.row, a.col).unwrap_or((a, b));
            let mut rect = self.rect(a, b);
            // A merge split by a page break between rows shows its text on each page,
            // centred in that page's part (across columns it continues instead).
            let (top, bottom) = (
                rect.y.max(page.area.y),
                rect.bottom().min(page.area.bottom()),
            );
            rect.y = top;
            rect.h = bottom - top;
            self.cell_at(&mut page, orig, rect);
        }
        page
    }

    /// Fill, frame and text of the cell `at`, drawn over `rect`.
    fn cell_at(&self, page: &mut Page, at: CellPos, rect: Rect) {
        if rect.h <= 0.0 || rect.w <= 0.0 {
            return;
        }
        let sheet = self.sheet;
        let style = sheet.style(at.row, at.col);
        if let Some(fill) = style.fill {
            page.fills.push((rect, fill));
        }
        page.frames.push(rect);
        let text = sheet.display(at.row, at.col);
        if text.is_empty() {
            return;
        }
        let value = sheet.value(at.row, at.col);
        let size = style.size.map_or(DEFAULT_SIZE, |t| f32::from(t) / 10.0) * self.zoom;
        // like the grid: all lines when the cell is tall enough, else the first
        let line_h = size * 1.25;
        let lines: Vec<String> = if rect.h >= 2.0 * line_h {
            text.lines().map(str::to_owned).collect()
        } else {
            text.lines().next().into_iter().map(str::to_owned).collect()
        };
        let color = match style.color {
            _ if matches!(value, CellValue::Error(_)) => ERROR_COLOR,
            Some(c) => c,
            None => [0, 0, 0],
        };
        let align = match style.align {
            Some(a) => a,
            None if value.is_numeric() => HAlign::Right,
            None => HAlign::Left,
        };
        page.texts.push(Text {
            rect,
            lines,
            size,
            bold: style.bold,
            italic: style.italic,
            color,
            align,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CellStyle, Locale};

    fn sheet(rows: u32, cols: u32) -> Sheet {
        let cells = (0..rows * cols)
            .map(|i| CellValue::Number(f64::from(i)))
            .collect();
        Sheet::from_cells("S".into(), rows, cols, cells, Locale::Invariant)
    }

    fn all(s: &Sheet) -> (CellPos, CellPos) {
        (CellPos::new(0, 0), CellPos::new(s.rows - 1, s.cols - 1))
    }

    #[test]
    fn bands_fill_pages_and_keep_at_least_one_line() {
        assert_eq!(bands(&[40.0, 40.0, 40.0], 100.0), vec![0..2, 2..3]);
        assert_eq!(bands(&[100.0, 100.0], 100.0), vec![0..1, 1..2]);
        assert_eq!(bands(&[], 100.0), Vec::<Range<usize>>::new());
        // a line bigger than the page gets a page of its own
        assert_eq!(bands(&[10.0, 150.0, 10.0], 100.0), vec![0..1, 1..2, 2..3]);
    }

    #[test]
    fn small_range_is_one_page() {
        let s = sheet(3, 2);
        let (a, b) = all(&s);
        let pages = paginate(&s, a, b, &[60.0, 80.0], &[15.0; 3]).unwrap();
        assert_eq!(pages.len(), 1);
        let p = &pages[0];
        assert_eq!((p.rows.clone(), p.cols.clone()), (0..3, 0..2));
        assert_eq!(p.frames.len(), 6);
        assert_eq!(p.texts.len(), 6);
        assert_eq!(
            p.area,
            Rect {
                x: MARGIN_X,
                y: MARGIN_Y,
                w: 140.0,
                h: 45.0
            }
        );
        // numbers go right, like on screen
        let b1 = &p.texts[1];
        assert_eq!(b1.lines, vec!["1".to_string()]);
        assert_eq!(b1.align, HAlign::Right);
        assert_eq!(
            b1.rect,
            Rect {
                x: MARGIN_X + 60.0,
                y: MARGIN_Y,
                w: 80.0,
                h: 15.0
            }
        );
    }

    #[test]
    fn pages_go_across_then_down() {
        let s = sheet(100, 10);
        let (a, b) = all(&s);
        // 10 columns of 100 pt: 4 fit across (494 pt); 100 rows of 15 pt: 48 fit down
        let pages = paginate(&s, a, b, &[100.0; 10], &[15.0; 100]).unwrap();
        let spans: Vec<_> = pages
            .iter()
            .map(|p| (p.rows.clone(), p.cols.clone()))
            .collect();
        assert_eq!(
            spans,
            vec![
                (0..48, 0..4),
                (0..48, 4..8),
                (0..48, 8..10),
                (48..96, 0..4),
                (48..96, 4..8),
                (48..96, 8..10),
                (96..100, 0..4),
                (96..100, 4..8),
                (96..100, 8..10),
            ]
        );
        // every page starts at the margin
        assert!(
            pages
                .iter()
                .all(|p| p.area.x == MARGIN_X && p.area.y == MARGIN_Y)
        );
        assert_eq!(pages[4].texts[0].lines, vec!["484".to_string()]);
    }

    #[test]
    fn column_wider_than_the_page_is_cut_to_it() {
        let s = sheet(1, 2);
        let (a, b) = all(&s);
        let pages = paginate(&s, a, b, &[2000.0, 50.0], &[15.0]).unwrap();
        assert_eq!(pages.len(), 2);
        assert!((pages[0].area.w - (A4.0 - 2.0 * MARGIN_X)).abs() < 0.01);
    }

    #[test]
    fn a_range_starting_inside_the_sheet() {
        let s = sheet(10, 10);
        let pages = paginate(
            &s,
            CellPos::new(2, 3),
            CellPos::new(3, 4),
            &[50.0; 2],
            &[15.0; 2],
        )
        .unwrap();
        assert_eq!(pages.len(), 1);
        let lines: Vec<_> = pages[0].texts.iter().map(|t| t.lines[0].clone()).collect();
        assert_eq!(lines, ["23", "24", "33", "34"]);
        assert_eq!(pages[0].texts[0].rect.x, MARGIN_X);
    }

    #[test]
    fn styles_become_fills_and_text_looks() {
        let mut s = sheet(1, 2);
        let style = CellStyle {
            bold: true,
            italic: true,
            color: Some([0, 0, 255]),
            fill: Some([255, 255, 0]),
            size: Some(140),
            align: Some(HAlign::Center),
        };
        s.set(0, 0, CellValue::Text("Hi".into()), None, style);
        s.set(
            0,
            1,
            CellValue::Error(crate::CellError::Div0),
            None,
            CellStyle::default(),
        );
        let (a, b) = all(&s);
        let p = &paginate(&s, a, b, &[50.0; 2], &[20.0]).unwrap()[0];
        assert_eq!(p.fills.len(), 1);
        assert_eq!(p.fills[0].1, [255, 255, 0]);
        let t = &p.texts[0];
        assert!(t.bold && t.italic);
        assert_eq!(
            (t.color, t.size, t.align),
            ([0, 0, 255], 14.0, HAlign::Center)
        );
        assert_eq!(p.texts[1].color, ERROR_COLOR);
    }

    #[test]
    fn tall_rows_print_every_line() {
        let mut s = sheet(2, 1);
        s.set(
            0,
            0,
            CellValue::Text("a\nb".into()),
            None,
            CellStyle::default(),
        );
        s.set(
            1,
            0,
            CellValue::Text("c\nd".into()),
            None,
            CellStyle::default(),
        );
        let (a, b) = all(&s);
        let p = &paginate(&s, a, b, &[50.0], &[40.0, 15.0]).unwrap()[0];
        assert_eq!(p.texts[0].lines, ["a", "b"]);
        assert_eq!(p.texts[1].lines, ["c"]);
    }

    #[test]
    fn merged_cells_print_as_one_across_pages() {
        let s = sheet(1, 4).with_file_styles(
            Default::default(),
            vec![(CellPos::new(0, 1), CellPos::new(0, 2))],
        );
        let (a, b) = all(&s);
        // B and C land on different pages
        let pages = paginate(&s, a, b, &[300.0; 4], &[15.0]).unwrap();
        assert_eq!(pages.len(), 4);
        let merged: Vec<_> = pages[1..3]
            .iter()
            .map(|p| p.texts.iter().find(|t| t.lines[0] == "1").map(|t| t.rect))
            .collect();
        // the text of B1 spans B:C on both pages, shifted by the page break
        let (r0, r1) = (merged[0].unwrap(), merged[1].unwrap());
        assert_eq!((r0.x, r0.w), (MARGIN_X, 600.0));
        assert!((r1.x - (MARGIN_X - 300.0)).abs() < 0.01 && r1.w == 600.0);
        // C1's own value is hidden under the merge
        assert!(
            pages
                .iter()
                .all(|p| p.texts.iter().all(|t| t.lines[0] != "2"))
        );
    }

    #[test]
    fn merge_split_between_rows_shows_its_text_on_each_page() {
        let s = sheet(2, 1).with_file_styles(
            Default::default(),
            vec![(CellPos::new(0, 0), CellPos::new(1, 0))],
        );
        let (a, b) = all(&s);
        let pages = paginate(&s, a, b, &[50.0], &[700.0, 700.0]).unwrap();
        assert_eq!(pages.len(), 2);
        for p in &pages {
            let t = &p.texts[0];
            assert_eq!(t.lines, ["0"]);
            assert_eq!((t.rect.y, t.rect.h), (MARGIN_Y, 700.0));
        }
    }

    #[test]
    fn merge_cut_by_the_range_keeps_its_text() {
        let s = sheet(1, 3).with_file_styles(
            Default::default(),
            vec![(CellPos::new(0, 0), CellPos::new(0, 1))],
        );
        // printing B1:C1 still shows A1's text over B1
        let p = &paginate(
            &s,
            CellPos::new(0, 1),
            CellPos::new(0, 2),
            &[50.0; 2],
            &[15.0],
        )
        .unwrap()[0];
        let lines: Vec<_> = p.texts.iter().map(|t| t.lines[0].as_str()).collect();
        assert_eq!(lines, ["2", "0"]);
        assert_eq!(p.texts[1].rect.w, 50.0);
    }

    #[test]
    fn too_many_pages_are_refused() {
        let s = sheet(1, 1);
        let rows = 50 * (MAX_PAGES as u32 + 1);
        let heights = vec![15.0; rows as usize];
        let res = paginate(
            &s,
            CellPos::new(0, 0),
            CellPos::new(rows - 1, 0),
            &[50.0],
            &heights,
        );
        assert!(matches!(res, Err(TooManyPages(n)) if n > MAX_PAGES));
    }

    #[test]
    fn broken_sizes_do_not_panic() {
        let s = sheet(2, 2);
        let (a, b) = all(&s);
        let pages = paginate(&s, a, b, &[f32::NAN], &[-5.0, f32::INFINITY]).unwrap();
        assert!(!pages.is_empty());
    }

    #[test]
    fn zero_height_hidden_rows_are_omitted_from_pages() {
        let s = sheet(3, 1);
        let (a, b) = all(&s);
        let pages = paginate(&s, a, b, &[60.0], &[15.0, 0.0, 15.0]).unwrap();
        assert_eq!(pages.len(), 1);
        let p = &pages[0];
        let lines: Vec<_> = p.texts.iter().map(|t| t.lines[0].as_str()).collect();
        // Row 1 ("1") has height 0 and must not be rendered; row 2 sits right below row 0.
        assert_eq!(lines, ["0", "2"]);
        assert_eq!(p.frames.len(), 2);
        assert_eq!(p.frames[1].y, p.frames[0].y + 15.0);
    }

    #[test]
    fn landscape_margins_and_zoom_come_from_the_setup() {
        let setup = PageSetup {
            landscape: true,
            margins: [20.0, 30.0, 40.0, 50.0],
            scale: 0.5,
            ..Default::default()
        };
        let s = sheet(2, 2).with_page_setup(setup);
        let (a, b) = all(&s);
        let p = &paginate(&s, a, b, &[100.0; 2], &[20.0; 2]).unwrap()[0];
        assert_eq!(p.size, (A4.1, A4.0));
        assert_eq!(
            p.area,
            Rect {
                x: 20.0,
                y: 40.0,
                w: 100.0,
                h: 20.0
            }
        );
        assert_eq!(p.texts[0].size, DEFAULT_SIZE * 0.5);
        assert_eq!(p.texts[1].rect.x, 70.0);
    }

    #[test]
    fn fit_to_one_page_wide_shrinks_but_never_grows() {
        let fit = |wide, tall| PageSetup {
            fit: Some((wide, tall)),
            ..Default::default()
        };
        let room = A4.0 - 2.0 * MARGIN_X;
        let s = sheet(3, 10).with_page_setup(fit(1, 0));
        let (a, b) = all(&s);
        let pages = paginate(&s, a, b, &[room / 5.0; 10], &[15.0; 3]).unwrap();
        assert_eq!(pages.len(), 1);
        assert!((pages[0].area.w - room).abs() < 0.01);
        // a small range stays at 100 %
        let s = sheet(2, 2).with_page_setup(fit(1, 1));
        let p = &paginate(&s, a, CellPos::new(1, 1), &[50.0; 2], &[15.0; 2]).unwrap()[0];
        assert_eq!(p.area.w, 100.0);
        // zoom is kept within Excel's 10 % to 400 %
        assert_eq!(fit(1, 1).zoom(1e9, 1.0), 0.1);
        let big = PageSetup {
            scale: 9.0,
            ..Default::default()
        };
        assert_eq!(big.zoom(1.0, 1.0), 4.0);
    }
}
