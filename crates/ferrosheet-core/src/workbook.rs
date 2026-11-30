//! Opening workbooks in any supported format and loading sheets on demand.

use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use calamine::{CellErrorType, Data, ExcelDateTime, Reader, Sheets, open_workbook_auto};

/// Rows in the early preview of a big `.xlsx` sheet (see [`Workbook::load_sheet_with_preview`]).
pub const PREVIEW_ROWS: u32 = 200;
use chrono::NaiveDate;

use crate::csv::TextFormat;
use crate::sheet::FileStyles;
use crate::styles::{self, Palette};
use crate::{CellError, CellPos, CellValue, Layout, Locale, Sheet};

/// File extensions ferrosheet can open.
pub const EXTENSIONS: &[&str] = &["xls", "xlsx", "xlsm", "xlsb", "ods", "csv", "tsv"];

/// Why a file or sheet could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Format(String),
    /// The parser gave up on the file (it panicked); the file is most likely damaged.
    Damaged,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "could not read the file: {e}"),
            LoadError::Format(e) => write!(f, "not a readable spreadsheet: {e}"),
            LoadError::Damaged => write!(f, "the file is damaged"),
        }
    }
}

impl std::error::Error for LoadError {}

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
    Calamine(Sheets<BufReader<File>>),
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
        let inner = guard(|| Ok(open_workbook_auto(path)?))?;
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
        let name = self.sheet_name(idx)?;
        let inner = match &mut self.inner {
            Inner::Calamine(inner) => inner,
            Inner::Text(text, _) => {
                let t = crate::csv::parse(text).map_err(LoadError::Format)?;
                return Ok(Sheet::from_cells(
                    name,
                    t.rows,
                    t.cols,
                    t.cells,
                    self.locale,
                ));
            }
        };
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
        let (file_styles, merges, layout) = file_look(inner, &self.path, idx, &name, rows, cols);
        Ok(Sheet::from_cells(name, rows, cols, cells, self.locale)
            .with_file_styles(file_styles, merges)
            .with_layout(layout))
    }

    /// Like [`load_sheet`](Self::load_sheet), but for big `.xlsx` sheets calls `preview`
    /// with the first [`PREVIEW_ROWS`] rows as soon as they are read, so the first screen
    /// can be shown long before the whole sheet is parsed. Other formats load as usual.
    pub fn load_sheet_with_preview(
        &mut self,
        idx: usize,
        preview: impl FnOnce(Sheet),
    ) -> Result<Sheet, LoadError> {
        let name = self.sheet_name(idx)?;
        let locale = self.locale;
        let path = &self.path;
        let Inner::Calamine(Sheets::Xlsx(xlsx)) = &mut self.inner else {
            return self.load_sheet(idx);
        };
        let streamed = guard(|| {
            let mut reader = xlsx
                .worksheet_cells_reader(&name)
                .map_err(|e| LoadError::Format(e.to_string()))?;
            let end = reader.dimensions().end;
            let (rows, cols) = (end.0 + 1, end.1 + 1);
            if rows <= PREVIEW_ROWS || u64::from(rows) * u64::from(cols) > 200_000_000 {
                return Ok(None); // small sheet or implausible size: the normal path
            }
            let mut cells = vec![CellValue::Empty; rows as usize * cols as usize];
            let mut palette = Palette::new();
            let record_ids = palette.ids_for(reader.styles());
            let mut ids: Vec<u16> = Vec::new();
            let mut preview = Some(preview);
            while let Some((cell, style)) = reader
                .next_cell_with_style_id()
                .map_err(|e| LoadError::Format(e.to_string()))?
            {
                let (r, c) = cell.get_position();
                if r >= rows || c >= cols {
                    return Ok(None); // the declared size was wrong: the normal path
                }
                if r >= PREVIEW_ROWS
                    && let Some(send) = preview.take()
                {
                    let n = (PREVIEW_ROWS * cols) as usize;
                    let first = cells[..n].to_vec();
                    let first_styles = FileStyles {
                        palette: palette.styles().to_vec(),
                        ids: ids.get(..n).map(<[u16]>::to_vec).unwrap_or_default(),
                    };
                    // the column widths sit at the start of the sheet part
                    let head = guard(|| Ok(styles::xlsx_extras(path, idx, Some(1 << 16))))
                        .map(|e| e.layout)
                        .unwrap_or_default();
                    send(
                        Sheet::from_cells(name.clone(), PREVIEW_ROWS, cols, first, locale)
                            .with_file_styles(first_styles, Vec::new())
                            .with_layout(head),
                    );
                }
                let i = r as usize * cols as usize + c as usize;
                cells[i] = convert(&Data::from(cell.get_value().clone()));
                let id = record_ids.get(style).copied().unwrap_or(0);
                if id != 0 {
                    if ids.is_empty() {
                        ids = vec![0; cells.len()];
                    }
                    ids[i] = id;
                }
            }
            Ok(Some((rows, cols, cells, palette.finish(ids))))
        })?;
        match streamed {
            Some((rows, cols, cells, file_styles)) => {
                let extras =
                    guard(|| Ok(styles::xlsx_extras(&self.path, idx, None))).unwrap_or_default();
                Ok(Sheet::from_cells(name, rows, cols, cells, locale)
                    .with_file_styles(file_styles, extras.merges)
                    .with_layout(extras.layout))
            }
            None => self.load_sheet(idx),
        }
    }

    /// Formulas of sheet `idx`, keyed by `(row, col)`, always starting with `=`.
    pub fn load_formulas(&mut self, idx: usize) -> Result<HashMap<(u32, u32), String>, LoadError> {
        let name = self.sheet_name(idx)?;
        let Inner::Calamine(inner) = &mut self.inner else {
            return Ok(HashMap::new());
        };
        let range = guard(|| Ok(inner.worksheet_formula(&name)?))?;
        let Some((r0, c0)) = range.start() else {
            return Ok(HashMap::new());
        };
        Ok(range
            .used_cells()
            .filter(|(_, _, f)| !f.is_empty())
            .map(|(r, c, f)| {
                let f = if f.starts_with('=') {
                    f.clone()
                } else {
                    format!("={f}")
                };
                ((r0 + r as u32, c0 + c as u32), f)
            })
            .collect())
    }

    fn sheet_name(&self, idx: usize) -> Result<String, LoadError> {
        self.sheet_names
            .get(idx)
            .cloned()
            .ok_or_else(|| LoadError::Format(format!("sheet {idx} is missing")))
    }
}

/// The cell formats, merged ranges, column widths and row heights of a sheet. They only
/// change the look, so a file whose formats cannot be read still opens, just plain.
fn file_look(
    inner: &mut Sheets<BufReader<File>>,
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
