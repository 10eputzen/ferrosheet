//! Opening workbooks in any supported format and loading sheets on demand.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use calamine::{
    CellErrorType, Data, ExcelDateTime, Ods, Reader, Sheets, Xls, Xlsb, Xlsx, open_workbook_from_rs,
};
use excel_rs_core::{ErrorCode, Format, Limits};

/// Rows in the early preview of a big `.xlsx` sheet (see [`Workbook::load_sheet_with_preview`]).
pub const PREVIEW_ROWS: u32 = 200;
use chrono::NaiveDate;

use crate::csv::TextFormat;
use crate::sheet::FileStyles;
use crate::styles::{self, Palette};
use crate::{CellError, CellPos, CellValue, EditSession, Layout, Locale, Sheet};

/// File extensions ferrosheet can open.
pub const EXTENSIONS: &[&str] = &["xls", "xlsx", "xlsm", "xlsb", "ods", "csv", "tsv"];

/// Largest grid allocated up front from the size an xlsx sheet declares (about 100 MB).
/// A bigger sheet is collected cell by cell, so memory follows the cells it really has.
const DECLARED_CELLS: usize = 4_000_000;

/// Limits for what a file may make the parser allocate before ferrosheet sees a
/// cell. Real files stay far below; a crafted one of a few kilobytes can claim
/// gigabytes, and a failed allocation ends the program instead of showing an error.
const LIMITS: Limits = Limits {
    max_bytes: 2 << 30,
    max_uncompressed_bytes: 4 << 30,
    max_rows: 1_048_576,
    max_cells: 25_000_000,
};

/// Why a file or sheet could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Format(String),
    /// The file claims more rows, cells or data than ferrosheet opens.
    TooLarge(String),
    /// The parser gave up on the file (it panicked); the file is most likely damaged.
    Damaged,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "could not read the file: {e}"),
            LoadError::Format(e) => write!(f, "not a readable spreadsheet: {e}"),
            LoadError::TooLarge(e) => write!(f, "the file is too large to open: {e}"),
            LoadError::Damaged => write!(f, "the file is damaged"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<excel_rs_core::Error> for LoadError {
    fn from(e: excel_rs_core::Error) -> Self {
        match e.code {
            ErrorCode::TooLarge => LoadError::TooLarge(e.message),
            _ => LoadError::Format(e.message),
        }
    }
}

impl From<calamine::Error> for LoadError {
    fn from(e: calamine::Error) -> Self {
        match e {
            calamine::Error::Io(e) => LoadError::Io(e),
            other => LoadError::Format(other.to_string()),
        }
    }
}

/// An open workbook. Sheets are read only when asked for.
pub struct Workbook {
    pub path: PathBuf,
    pub sheet_names: Vec<String>,
    /// How loaded sheets render their values.
    pub locale: Locale,
    inner: Inner,
}

// One per open file, so boxing the big variant would buy nothing.
#[allow(clippy::large_enum_variant)]
enum Inner {
    Calamine(Sheets<Cursor<Vec<u8>>>),
    /// Delimited text: one sheet, parsed when it is loaded.
    Text(String, TextFormat),
}

fn is_text_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("csv") || e.eq_ignore_ascii_case("tsv"))
}

impl Workbook {
    pub fn open(path: &Path, locale: Locale) -> Result<Workbook, LoadError> {
        if !path.exists() {
            return Err(LoadError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                path.display().to_string(),
            )));
        }
        if is_text_file(path) {
            let (text, encoding) = crate::csv::decode(std::fs::read(path).map_err(LoadError::Io)?);
            let format = TextFormat::detect(&text, encoding);
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            return Ok(Workbook {
                path: path.to_path_buf(),
                sheet_names: vec![name.into_owned()],
                locale,
                inner: Inner::Text(text, format),
            });
        }
        let size = std::fs::metadata(path).map_err(LoadError::Io)?.len();
        if size > LIMITS.max_bytes as u64 {
            return Err(LoadError::TooLarge(format!(
                "more than {} bytes",
                LIMITS.max_bytes
            )));
        }
        let bytes = std::fs::read(path).map_err(LoadError::Io)?;
        let inner = guard(|| open_checked(path, bytes))?;
        Ok(Workbook {
            path: path.to_path_buf(),
            sheet_names: inner.sheet_names(),
            locale,
            inner: Inner::Calamine(inner),
        })
    }

    /// The file's defined names (workbook-wide ones; name and formula, without `=`),
    /// leaving out Excel's internal ones (`_xlnm.…`, such as print areas).
    pub fn defined_names(&self) -> Vec<(String, String)> {
        match &self.inner {
            Inner::Calamine(inner) => inner
                .defined_names()
                .iter()
                .filter(|(n, _)| !n.starts_with("_xlnm."))
                .cloned()
                .collect(),
            Inner::Text(..) => Vec::new(),
        }
    }

    /// How a `.csv`/`.tsv` file is written, `None` for spreadsheet formats.
    pub fn text_format(&self) -> Option<TextFormat> {
        match self.inner {
            Inner::Text(_, f) => Some(f),
            Inner::Calamine(_) => None,
        }
    }

    /// Reads sheet `idx` and converts it into a display-ready [`Sheet`].
    pub fn load_sheet(&mut self, idx: usize) -> Result<Sheet, LoadError> {
        self.load_sheet_with_preview(idx, |_| {})
    }

    /// Like [`load_sheet`](Self::load_sheet), but for big `.xlsx` sheets calls `preview`
    /// with the first [`PREVIEW_ROWS`] rows as soon as they are read, so the first screen
    /// can be shown long before the whole sheet is parsed. Other formats load as usual.
    pub fn load_sheet_with_preview(
        &mut self,
        idx: usize,
        preview: impl FnOnce(Sheet),
    ) -> Result<Sheet, LoadError> {
        let area = self.print_area(&self.sheet_name(idx)?);
        self.read_sheet(idx, preview)
            .map(|sheet| sheet.with_print_area(area))
    }

    /// The print area the file defines for the sheet `name`: the first range of its
    /// `Print_Area` name (Excel prints further ranges on pages of their own).
    fn print_area(&self, name: &str) -> Option<(crate::CellPos, crate::CellPos)> {
        let Inner::Calamine(inner) = &self.inner else {
            return None;
        };
        inner
            .defined_names()
            .iter()
            .filter(|(n, _)| {
                let n = n.strip_prefix("_xlnm.").unwrap_or(n);
                n.eq_ignore_ascii_case("Print_Area")
            })
            .find_map(|(_, formula)| {
                let f = formula.trim().trim_start_matches('=');
                let (sheet, a, b) = crate::parse_reference(f)
                    .or_else(|| crate::parse_reference(f.split(',').next()?))?;
                sheet
                    .is_some_and(|s| s.to_lowercase() == name.to_lowercase())
                    .then_some((a, b))
            })
    }

    fn read_sheet(&mut self, idx: usize, preview: impl FnOnce(Sheet)) -> Result<Sheet, LoadError> {
        let name = self.sheet_name(idx)?;
        let locale = self.locale;
        let path = &self.path;
        let inner = match &mut self.inner {
            Inner::Calamine(inner) => inner,
            Inner::Text(text, _) => {
                let t = crate::csv::parse(text).map_err(LoadError::Format)?;
                return Ok(Sheet::from_cells(name, t.rows, t.cols, t.cells, locale));
            }
        };
        match inner {
            // xlsx and xlsb are read cell by cell: a sheet can name a cell far away,
            // and calamine's own grid would be allocated before any limit applies.
            Sheets::Xlsx(xlsx) => {
                let (sheet, file_styles) =
                    guard(|| xlsx_cells(xlsx, &name, path, idx, locale, preview))?;
                let extras = guard(|| Ok(styles::xlsx_extras(path, idx, None))).unwrap_or_default();
                Ok(sheet
                    .with_file_styles(file_styles, extras.merges)
                    .with_layout(extras.layout)
                    .with_filter(extras.filter)
                    .with_page_setup(extras.page_setup))
            }
            Sheets::Xlsb(xlsb) => {
                let grid = guard(|| {
                    let mut reader = xlsb
                        .worksheet_cells_reader(&name)
                        .map_err(|e| LoadError::Format(e.to_string()))?;
                    let mut grid = Grid::sparse();
                    while let Some(cell) = reader
                        .next_cell()
                        .map_err(|e| LoadError::Format(e.to_string()))?
                    {
                        let value = convert(&Data::from(cell.get_value().clone()));
                        grid.set(cell.get_position(), value, 0)?;
                    }
                    Ok(grid)
                })?;
                let (rows, cols) = (grid.rows, grid.cols);
                let (file_styles, merges, layout) = file_look(inner, path, idx, &name, rows, cols);
                Ok(grid
                    .into_sheet(name, locale)
                    .with_file_styles(file_styles, merges)
                    .with_layout(layout))
            }
            // xls and ods: the checks in `open` bounded the grids calamine builds.
            _ => {
                let range = guard(|| {
                    Ok(inner
                        .worksheet_range_at(idx)
                        .ok_or_else(|| LoadError::Format(format!("sheet {idx} is missing")))??)
                })?;
                let Some((r0, c0)) = range.start() else {
                    return Ok(Sheet::empty(name));
                };
                let (height, width) = range.get_size();
                let (rows, cols) = (r0 + height as u32, c0 + width as u32);
                let mut cells = vec![CellValue::Empty; rows as usize * cols as usize];
                for (r, c, data) in range.used_cells() {
                    let idx = (r0 as usize + r) * cols as usize + c0 as usize + c;
                    cells[idx] = convert(data);
                }
                let (file_styles, merges, layout) = file_look(inner, path, idx, &name, rows, cols);
                Ok(Sheet::from_cells(name, rows, cols, cells, locale)
                    .with_file_styles(file_styles, merges)
                    .with_layout(layout))
            }
        }
    }

    /// Formulas of sheet `idx`, keyed by `(row, col)`, always starting with `=`.
    pub fn load_formulas(&mut self, idx: usize) -> Result<HashMap<(u32, u32), String>, LoadError> {
        let name = self.sheet_name(idx)?;
        let Inner::Calamine(inner) = &mut self.inner else {
            return Ok(HashMap::new());
        };
        let with_equals = |f: String| {
            if f.starts_with('=') {
                f
            } else {
                format!("={f}")
            }
        };
        // xlsx and xlsb cell by cell, for the same reason as their values.
        let mut formulas = HashMap::new();
        let mut add = |cell: calamine::Cell<String>| -> Result<(), LoadError> {
            if !cell.get_value().is_empty() {
                if formulas.len() >= LIMITS.max_cells {
                    return Err(LoadError::TooLarge(format!(
                        "more than {} formulas",
                        LIMITS.max_cells
                    )));
                }
                let pos = cell.get_position();
                formulas.insert(pos, with_equals(cell.get_value().clone()));
            }
            Ok(())
        };
        match inner {
            Sheets::Xlsx(xlsx) => {
                guard(|| {
                    let mut reader = xlsx
                        .worksheet_cells_reader(&name)
                        .map_err(|e| LoadError::Format(e.to_string()))?;
                    while let Some(cell) = reader
                        .next_formula()
                        .map_err(|e| LoadError::Format(e.to_string()))?
                    {
                        add(cell)?;
                    }
                    Ok(())
                })?;
                return Ok(formulas);
            }
            Sheets::Xlsb(xlsb) => {
                guard(|| {
                    let mut reader = xlsb
                        .worksheet_cells_reader(&name)
                        .map_err(|e| LoadError::Format(e.to_string()))?;
                    while let Some(cell) = reader
                        .next_formula()
                        .map_err(|e| LoadError::Format(e.to_string()))?
                    {
                        add(cell)?;
                    }
                    Ok(())
                })?;
                return Ok(formulas);
            }
            _ => {}
        }
        let range = guard(|| Ok(inner.worksheet_formula(&name)?))?;
        let Some((r0, c0)) = range.start() else {
            return Ok(HashMap::new());
        };
        Ok(range
            .used_cells()
            .filter(|(_, _, f)| !f.is_empty())
            .map(|(r, c, f)| ((r0 + r as u32, c0 + c as u32), with_equals(f.clone())))
            .collect())
    }

    /// Computes the formulas an `.xlsx` stores without a result (files written by a
    /// library rather than a spreadsheet program) and returns `sheet` with them filled
    /// in. `None` if there is nothing to fill, or the file cannot be recalculated.
    pub fn fill_missing_results(
        &mut self,
        idx: usize,
        sheet: &Sheet,
        formulas: &HashMap<(u32, u32), String>,
    ) -> Option<Sheet> {
        if !matches!(self.inner, Inner::Calamine(Sheets::Xlsx(_))) {
            return None;
        }
        let missing: Vec<_> = formulas
            .keys()
            .filter(|&&(r, c)| *sheet.value(r, c) == CellValue::Empty)
            // the grid stays within the same bounds as when it is read
            .filter(|&&(r, c)| {
                let rows = sheet.rows.max(r + 1) as usize;
                let cols = sheet.cols.max(c + 1) as usize;
                rows <= LIMITS.max_rows && rows.saturating_mul(cols) <= LIMITS.max_cells
            })
            .copied()
            .collect();
        if missing.is_empty() {
            return None;
        }
        let name = self.sheet_name(idx).ok()?;
        let results = guard(|| {
            let mut session =
                EditSession::open_xlsx(&self.path, self.locale).map_err(LoadError::Format)?;
            Ok(session.results(&name, &missing))
        })
        .ok()?;
        if results.is_empty() {
            return None;
        }
        let mut filled = sheet.clone();
        for u in results {
            filled.set_result(u.row, u.col, u.value, u.formatted);
        }
        Some(filled)
    }

    fn sheet_name(&self, idx: usize) -> Result<String, LoadError> {
        self.sheet_names
            .get(idx)
            .cloned()
            .ok_or_else(|| LoadError::Format(format!("sheet {idx} is missing")))
    }
}

/// The cells of a sheet read one by one, with their style ids. While the cells stay
/// inside the size the sheet declares they go straight into a grid of that size;
/// the declared size is only trusted within [`LIMITS`]. A cell outside it switches to
/// collecting cells and bounding the extent as they come.
struct Grid {
    rows: u32,
    cols: u32,
    /// Row-major cells and style ids while the declared size holds.
    dense: Option<(Vec<CellValue>, Vec<u16>)>,
    sparse: Vec<(u32, u32, CellValue, u16)>,
    /// Cell records seen, also empty ones, so a sheet repeating a cell stops early.
    seen: usize,
}

impl Grid {
    fn sparse() -> Grid {
        Grid {
            rows: 0,
            cols: 0,
            dense: None,
            sparse: Vec::new(),
            seen: 0,
        }
    }

    /// A grid of the declared size, if it is within the limits.
    fn declared(rows: u32, cols: u32) -> Grid {
        let fits = rows as usize <= LIMITS.max_rows
            && (rows as usize).saturating_mul(cols as usize) <= DECLARED_CELLS;
        let mut grid = Grid::sparse();
        if fits && rows > 0 && cols > 0 {
            grid.rows = rows;
            grid.cols = cols;
            grid.dense = Some((
                vec![CellValue::Empty; rows as usize * cols as usize],
                Vec::new(),
            ));
        }
        grid
    }

    fn set(&mut self, (r, c): (u32, u32), value: CellValue, style: u16) -> Result<(), LoadError> {
        self.seen += 1;
        if self.seen > LIMITS.max_cells {
            return Err(LoadError::TooLarge(format!(
                "more than {} cell records",
                LIMITS.max_cells
            )));
        }
        if let Some((cells, ids)) = &mut self.dense {
            if r < self.rows && c < self.cols {
                let i = r as usize * self.cols as usize + c as usize;
                if style != 0 && ids.is_empty() {
                    *ids = vec![0; cells.len()];
                }
                if !ids.is_empty() {
                    ids[i] = style;
                }
                cells[i] = value;
                return Ok(());
            }
            self.make_sparse();
        }
        if value == CellValue::Empty {
            // A formatted empty cell does not widen the sheet (see `into_cells`), so it
            // is kept without a size check; the record count bounds how many there are.
            if style != 0 {
                self.sparse.push((r, c, value, style));
            }
            return Ok(());
        }
        let (rows, cols) = (self.rows.max(r + 1), self.cols.max(c + 1));
        if rows as usize > LIMITS.max_rows {
            return Err(LoadError::TooLarge(format!(
                "more than {} rows",
                LIMITS.max_rows
            )));
        }
        if (rows as usize).saturating_mul(cols as usize) > LIMITS.max_cells {
            return Err(LoadError::TooLarge(format!(
                "more than {} cells",
                LIMITS.max_cells
            )));
        }
        (self.rows, self.cols) = (rows, cols);
        self.sparse.push((r, c, value, style));
        Ok(())
    }

    /// Moves the cells of the dense grid into the list; the extent becomes what is used.
    fn make_sparse(&mut self) {
        let Some((cells, ids)) = self.dense.take() else {
            return;
        };
        let cols = self.cols as usize;
        (self.rows, self.cols) = (0, 0);
        for (i, value) in cells.into_iter().enumerate() {
            let style = ids.get(i).copied().unwrap_or(0);
            if value != CellValue::Empty || style != 0 {
                let (r, c) = ((i / cols) as u32, (i % cols) as u32);
                if value != CellValue::Empty {
                    (self.rows, self.cols) = (self.rows.max(r + 1), self.cols.max(c + 1));
                }
                self.sparse.push((r, c, value, style));
            }
        }
    }

    /// The first `rows` rows (fewer if the sheet has fewer), with their style ids.
    fn head(&self, rows: u32) -> (u32, Vec<CellValue>, Vec<u16>) {
        let rows = rows.min(self.rows);
        let n = rows as usize * self.cols as usize;
        match &self.dense {
            Some((cells, ids)) => (
                rows,
                cells[..n].to_vec(),
                ids.get(..n).map(<[u16]>::to_vec).unwrap_or_default(),
            ),
            None => {
                let mut cells = vec![CellValue::Empty; n];
                let mut ids = Vec::new();
                for (r, c, value, style) in self.sparse.iter().filter(|e| e.0 < rows) {
                    let i = *r as usize * self.cols as usize + *c as usize;
                    cells[i] = value.clone();
                    if *style != 0 {
                        if ids.is_empty() {
                            ids = vec![0; n];
                        }
                        ids[i] = *style;
                    }
                }
                (rows, cells, ids)
            }
        }
    }

    /// Cells and style ids, row-major. A sheet longer than the preview that kept to its
    /// declared size keeps that size, formatted empty rows included. Otherwise the
    /// sheet ends at the last cell with a value (as calamine sizes it), and formats of
    /// empty cells beyond it are dropped.
    fn into_cells(mut self) -> (u32, u32, Vec<CellValue>, Vec<u16>) {
        if self.dense.is_some() && self.rows > PREVIEW_ROWS {
            let (cells, ids) = self.dense.take().unwrap_or_default();
            return (self.rows, self.cols, cells, ids);
        }
        if let Some((cells, _)) = &self.dense {
            let cols = self.cols as usize;
            let (mut rows, mut used_cols) = (0, 0);
            for (i, _) in cells
                .iter()
                .enumerate()
                .filter(|(_, v)| **v != CellValue::Empty)
            {
                rows = rows.max(i / cols + 1);
                used_cols = used_cols.max(i % cols + 1);
            }
            if (rows, used_cols) == (self.rows as usize, cols) {
                let (cells, ids) = self.dense.take().unwrap_or_default();
                return (self.rows, self.cols, cells, ids);
            }
            self.make_sparse();
        }
        let (rows, cols) = self
            .sparse
            .iter()
            .filter(|e| e.2 != CellValue::Empty)
            .fold((0, 0), |(r, c), e| (r.max(e.0 + 1), c.max(e.1 + 1)));
        let n = rows as usize * cols as usize;
        let mut cells = vec![CellValue::Empty; n];
        let mut ids = Vec::new();
        for (r, c, value, style) in self.sparse {
            if r >= rows || c >= cols {
                continue;
            }
            let i = r as usize * cols as usize + c as usize;
            cells[i] = value;
            if style != 0 {
                if ids.is_empty() {
                    ids = vec![0; n];
                }
                ids[i] = style;
            }
        }
        (rows, cols, cells, ids)
    }

    fn into_sheet(self, name: String, locale: Locale) -> Sheet {
        let (rows, cols, cells, _) = self.into_cells();
        if rows == 0 || cols == 0 {
            return Sheet::empty(name);
        }
        Sheet::from_cells(name, rows, cols, cells, locale)
    }
}

/// Reads an xlsx sheet cell by cell with its formats. Sends the first [`PREVIEW_ROWS`]
/// rows to `preview` once they are read, if the sheet is longer.
fn xlsx_cells(
    xlsx: &mut calamine::Xlsx<Cursor<Vec<u8>>>,
    name: &str,
    path: &Path,
    idx: usize,
    locale: Locale,
    preview: impl FnOnce(Sheet),
) -> Result<(Sheet, FileStyles), LoadError> {
    let mut reader = xlsx
        .worksheet_cells_reader(name)
        .map_err(|e| LoadError::Format(e.to_string()))?;
    let end = reader.dimensions().end;
    let mut grid = Grid::declared(end.0.saturating_add(1), end.1.saturating_add(1));
    let mut palette = Palette::new();
    let record_ids = palette.ids_for(reader.styles());
    let mut preview = (grid.rows > PREVIEW_ROWS).then_some(preview);
    while let Some((cell, style)) = reader
        .next_cell_with_style_id()
        .map_err(|e| LoadError::Format(e.to_string()))?
    {
        let (r, c) = cell.get_position();
        if r >= PREVIEW_ROWS
            && let Some(send) = preview.take()
        {
            let (rows, cells, ids) = grid.head(PREVIEW_ROWS);
            let first_styles = palette.with_ids(ids);
            // the column widths sit at the start of the sheet part
            let head = guard(|| Ok(styles::xlsx_extras(path, idx, Some(1 << 16))))
                .map(|e| e.layout)
                .unwrap_or_default();
            send(
                Sheet::from_cells(name.to_owned(), rows, grid.cols, cells, locale)
                    .with_file_styles(first_styles, Vec::new())
                    .with_layout(head),
            );
        }
        let id = record_ids.get(style).copied().unwrap_or(0);
        grid.set((r, c), convert(&Data::from(cell.get_value().clone())), id)?;
    }
    let (rows, cols, cells, ids) = grid.into_cells();
    if rows == 0 || cols == 0 {
        return Ok((Sheet::empty(name.to_owned()), FileStyles::default()));
    }
    let sheet = Sheet::from_cells(name.to_owned(), rows, cols, cells, locale);
    Ok((sheet, palette.finish(ids)))
}

/// The cell formats, merged ranges, column widths and row heights of a sheet. They only
/// change the look, so a file whose formats cannot be read still opens, just plain.
fn file_look(
    inner: &mut Sheets<Cursor<Vec<u8>>>,
    path: &Path,
    idx: usize,
    name: &str,
    rows: u32,
    cols: u32,
) -> (FileStyles, Vec<(CellPos, CellPos)>, Layout) {
    if let Sheets::Xlsb(_) = inner {
        let look = guard(|| Ok(crate::xlsb::read(path, name, rows, cols)))
            .ok()
            .flatten()
            .unwrap_or_default();
        return (look.styles, look.merges, look.layout);
    }
    if let Sheets::Ods(_) = inner {
        let look = guard(|| Ok(crate::ods::read(path, idx, rows, cols)))
            .ok()
            .flatten()
            .unwrap_or_default();
        return (look.styles, look.merges, look.layout);
    }
    let xls = match inner {
        Sheets::Xls(_) => guard(|| Ok(crate::xls::read(path, name, rows, cols)))
            .ok()
            .flatten(),
        _ => None,
    };
    let (file_styles, xls_layout) = match xls {
        Some(look) => (look.styles, Some(look.layout)),
        None => (
            guard(|| Ok(inner.worksheet_style(name).ok()))
                .ok()
                .flatten()
                .map(|range| styles::from_range(&range, rows, cols))
                .unwrap_or_default(),
            None,
        ),
    };
    let merges = guard(|| {
        Ok(match inner {
            Sheets::Xlsx(x) => x.merge_cells_by_sheet_name(name).ok(),
            Sheets::Xls(x) => x.merge_cells_by_sheet_name(name).ok(),
            _ => None,
        })
    })
    .ok()
    .flatten()
    .map(styles::merges)
    .unwrap_or_default();
    let layout = match inner {
        Sheets::Xlsx(_) => {
            guard(|| Ok(styles::xlsx_extras(path, idx, None).layout)).unwrap_or_default()
        }
        _ => xls_layout.unwrap_or_default(),
    };
    (file_styles, merges, layout)
}

/// The format calamine reads a file as: by its extension, else by its content.
fn spreadsheet_format(path: &Path, bytes: &[u8]) -> Result<Format, LoadError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    Ok(match ext.to_ascii_lowercase().as_str() {
        "xls" | "xla" => Format::Xls,
        "xlsx" | "xlsm" | "xlam" => Format::Xlsx,
        "xlsb" => Format::Xlsb,
        "ods" => Format::Ods,
        _ => match excel_rs_core::detect(bytes)? {
            Format::Csv => return Err(LoadError::Format("not a spreadsheet file".into())),
            format => format,
        },
    })
}

/// Opens a workbook from its bytes after the checks against files that would make
/// the parser allocate gigabytes.
fn open_checked(path: &Path, bytes: Vec<u8>) -> Result<Sheets<Cursor<Vec<u8>>>, LoadError> {
    let format = spreadsheet_format(path, &bytes)?;
    excel_rs_core::check(&bytes, format, &LIMITS)?;
    // calamine rejects zip headers that differ in the time or the data descriptor flag,
    // which some programs write. Settles these two only.
    let aligned = match excel_rs_core::align_zip_headers(&bytes)? {
        Cow::Owned(aligned) => Some(aligned),
        Cow::Borrowed(_) => None,
    };
    let rs = Cursor::new(aligned.unwrap_or(bytes));
    let err = |e: calamine::Error| LoadError::from(e);
    Ok(match format {
        Format::Xls => {
            Sheets::Xls(open_workbook_from_rs::<Xls<_>, _>(rs).map_err(|e| err(e.into()))?)
        }
        Format::Xlsx => {
            Sheets::Xlsx(open_workbook_from_rs::<Xlsx<_>, _>(rs).map_err(|e| err(e.into()))?)
        }
        Format::Xlsb => {
            Sheets::Xlsb(open_workbook_from_rs::<Xlsb<_>, _>(rs).map_err(|e| err(e.into()))?)
        }
        Format::Ods => {
            Sheets::Ods(open_workbook_from_rs::<Ods<_>, _>(rs).map_err(|e| err(e.into()))?)
        }
        Format::Csv => return Err(LoadError::Format("not a spreadsheet file".into())),
    })
}

/// Runs a parser call and turns a panic into an error. Damaged files can make the
/// parser index out of bounds; the user should see a message, not a crashed app.
fn guard<T>(f: impl FnOnce() -> Result<T, LoadError>) -> Result<T, LoadError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(LoadError::Damaged))
}

fn convert(data: &Data) -> CellValue {
    match data {
        Data::Empty => CellValue::Empty,
        Data::String(s) => CellValue::Text(s.as_str().into()),
        Data::DateTimeIso(s) => {
            iso_datetime(s).map_or_else(|| CellValue::Text(s.as_str().into()), CellValue::DateTime)
        }
        Data::DurationIso(s) => {
            iso_duration(s).map_or_else(|| CellValue::Text(s.as_str().into()), CellValue::Duration)
        }
        Data::Int(i) => CellValue::Number(*i as f64),
        Data::Float(f) => CellValue::Number(*f),
        Data::Bool(b) => CellValue::Bool(*b),
        Data::DateTime(d) if d.is_duration() => CellValue::Duration(d.as_f64()),
        Data::DateTime(d) => CellValue::DateTime(serial_1900(d)),
        Data::Error(e) => CellValue::Error(match e {
            CellErrorType::Div0 => CellError::Div0,
            CellErrorType::NA => CellError::NA,
            CellErrorType::Name => CellError::Name,
            CellErrorType::Null => CellError::Null,
            CellErrorType::Num => CellError::Num,
            CellErrorType::Ref => CellError::Ref,
            CellErrorType::Value => CellError::Value,
            CellErrorType::GettingData => CellError::GettingData,
            // calamine marks the enum as non-exhaustive; show unknown kinds as #VALUE!.
            _ => CellError::Value,
        }),
    }
}

/// Normalises a date to the 1900 date system (files may use the 1904 system).
fn serial_1900(d: &ExcelDateTime) -> f64 {
    let raw = d.as_f64();
    if raw < 61.0 {
        return raw; // pure times and the first days of 1900 need no conversion
    }
    d.as_datetime()
        .map(|dt| (dt - base_1900()).num_milliseconds() as f64 / 86_400_000.0)
        .unwrap_or(raw)
}

fn base_1900() -> chrono::NaiveDateTime {
    NaiveDate::from_ymd_opt(1899, 12, 30)
        .and_then(|b| b.and_hms_opt(0, 0, 0))
        .expect("valid base date")
}

/// ODS dates (`2021-01-01`, `2021-01-01T10:10:10[.fff]`) as 1900 serial.
fn iso_datetime(s: &str) -> Option<f64> {
    let dt = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| {
            NaiveDate::parse_from_str(s, "%Y-%m-%d").map(|d| d.and_time(Default::default()))
        })
        .ok()?;
    Some((dt - base_1900()).num_milliseconds() as f64 / 86_400_000.0)
}

/// ODS durations (`PT10H10M10.5S`, `P1DT2H`) in days.
fn iso_duration(s: &str) -> Option<f64> {
    let (neg, s) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
    let s = s.strip_prefix('P')?;
    let (mut secs, mut num, mut in_time) = (0.0, String::new(), false);
    for ch in s.chars() {
        match ch {
            'T' => in_time = true,
            '0'..='9' | '.' | ',' => num.push(if ch == ',' { '.' } else { ch }),
            unit => {
                let n: f64 = num.parse().ok()?;
                num.clear();
                secs += n * match (unit, in_time) {
                    ('D', false) => 86_400.0,
                    ('H', true) => 3_600.0,
                    ('M', true) => 60.0,
                    ('S', true) => 1.0,
                    _ => return None,
                };
            }
        }
    }
    num.is_empty()
        .then_some(if neg { -secs } else { secs } / 86_400.0)
}

/// Column letters: 0 → `A`, 25 → `Z`, 26 → `AA`.
pub fn column_name(mut c: u32) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    out.reverse();
    String::from_utf8(out).expect("ASCII")
}

/// Cell address like `B3` for `(2, 1)`.
pub fn cell_address(r: u32, c: u32) -> String {
    format!("{}{}", column_name(c), r + 1)
}
