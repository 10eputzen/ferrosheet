//! Cell formats from `.xlsx`/`.xls` files, turned into [`CellStyle`]s.

use std::collections::HashMap;

use calamine::{FillPattern, FontStyle, HorizontalAlignment, Style, StyleRange};

use crate::CellPos;
use crate::layout::{chars_to_px, points_to_px};
use crate::numfmt::NumFmt;
use crate::sheet::FileStyles;
use crate::{CellStyle, HAlign, Layout};

/// What ferrosheet shows of a file's cell format.
pub(crate) fn convert(style: &Style) -> CellStyle {
    let rgb = |c: &calamine::Color| [c.red, c.green, c.blue];
    let mut out = CellStyle::default();
    if let Some(font) = &style.font {
        out.bold = font.is_bold();
        out.italic = font.style == FontStyle::Italic;
        // black text is what the theme shows anyway (as for edited cells)
        out.color = font.color.as_ref().map(rgb).filter(|&c| c != [0, 0, 0]);
        out.size = font
            .size
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| (s * 10.0).round().min(4090.0) as u16)
            .filter(|&s| s != 110);
    }
    if let Some(fill) = &style.fill
        && fill.pattern == FillPattern::Solid
    {
        // patterns other than solid are left out rather than shown as a wrong colour
        out.fill = fill
            .foreground_color
            .as_ref()
            .map(rgb)
            .filter(|&c| c != [255, 255, 255]);
    }
    if let Some(a) = &style.alignment {
        out.align = match a.horizontal {
            HorizontalAlignment::Left => Some(HAlign::Left),
            HorizontalAlignment::Center | HorizontalAlignment::CenterContinuous => {
                Some(HAlign::Center)
            }
            HorizontalAlignment::Right => Some(HAlign::Right),
            _ => None,
        };
    }
    out
}

/// Collects distinct looks (style and number format); id 0 is the default one.
pub(crate) struct Palette {
    ids: HashMap<(CellStyle, String), u16>,
    looks: FileStyles,
}

impl Palette {
    pub fn new() -> Palette {
        Palette {
            ids: HashMap::from([((CellStyle::default(), String::new()), 0)]),
            looks: FileStyles {
                palette: vec![CellStyle::default()],
                formats: vec![None],
                ids: Vec::new(),
            },
        }
    }

    /// `code` is the number format as Excel writes it, empty for the general one.
    pub fn id(&mut self, style: CellStyle, code: &str) -> u16 {
        let format = NumFmt::parse(code);
        let code = if format.is_some() { code } else { "" };
        let key = (style, code.to_owned());
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let Ok(id) = u16::try_from(self.looks.palette.len()) else {
            return 0; // more distinct looks than anyone can tell apart
        };
        self.looks.palette.push(style);
        self.looks.formats.push(format);
        self.ids.insert(key, id);
        id
    }

    /// The looks so far for cells with these `ids`.
    pub fn with_ids(&self, ids: Vec<u16>) -> FileStyles {
        FileStyles {
            ids,
            ..self.looks.clone()
        }
    }

    /// Palette ids for a workbook's style records, in their order.
    pub fn ids_for(&mut self, records: &[Style]) -> Vec<u16> {
        records.iter().map(|s| self.id_of(s)).collect()
    }

    fn id_of(&mut self, record: &Style) -> u16 {
        let format = record.number_format.as_ref();
        let code = format.map_or("", |f| f.format_code.as_str());
        self.id(convert(record), code)
    }

    pub fn finish(self, ids: Vec<u16>) -> FileStyles {
        FileStyles { ids, ..self.looks }
    }
}

/// Styles of a `rows` × `cols` sheet from calamine's per-cell styles.
pub(crate) fn from_range(range: &StyleRange, rows: u32, cols: u32) -> FileStyles {
    let mut palette = Palette::new();
    let mut ids = Vec::new();
    // cells with the same style share one record, so convert each record once
    let mut seen: HashMap<*const Style, u16> = HashMap::new();
    for (r, c, style) in range.cells() {
        if r >= rows || c >= cols {
            continue; // styled cells outside the values (e.g. formatted empty columns)
        }
        let id = *seen
            .entry(style as *const Style)
            .or_insert_with(|| palette.id_of(style));
        if id != 0 {
            if ids.is_empty() {
                ids = vec![0; rows as usize * cols as usize];
            }
            ids[r as usize * cols as usize + c as usize] = id;
        }
    }
    palette.finish(ids)
}

/// Merged ranges as (top left, bottom right).
pub(crate) fn merges(dims: Vec<calamine::Dimensions>) -> Vec<(CellPos, CellPos)> {
    dims.into_iter()
        .filter(|d| d.start != d.end)
        .map(|d| {
            (
                CellPos::new(d.start.0, d.start.1),
                CellPos::new(d.end.0, d.end.1),
            )
        })
        .collect()
}

/// What a scan of an `.xlsx` sheet part finds besides the cells.
#[derive(Default)]
pub(crate) struct XlsxExtras {
    pub merges: Vec<(CellPos, CellPos)>,
    pub layout: Layout,
    /// The sheet's AutoFilter (only when the whole part was read).
    pub filter: Option<crate::AutoFilter>,
    /// Paper, margins and scaling (only when the whole part was read).
    pub page_setup: crate::PageSetup,
}

/// Merged ranges, column widths and row heights of sheet `idx` of an `.xlsx`, found by
/// scanning the sheet part for their tags. Much cheaper than parsing the sheet's XML a
/// second time, which matters for big sheets. `limit` stops after that many bytes (the
/// column widths sit before the cells). Empty when the part cannot be read.
pub(crate) fn xlsx_extras(path: &std::path::Path, idx: usize, limit: Option<usize>) -> XlsxExtras {
    use std::io::Read;
    let mut out = XlsxExtras::default();
    let Some((mut zip, parts)) = crate::frozen::sheet_parts(path) else {
        return out;
    };
    let Some(Some(part)) = parts.get(idx) else {
        return out;
    };
    let Ok(mut entry) = zip.by_name(part) else {
        return out;
    };
    let tag = regex::bytes::Regex::new(
        r"<(?:\w+:)?(?:mergeCell|row|col|sheetFormatPr|pageSetup|pageMargins|pageSetUpPr)\s[^>]*>|</?(?:\w+:)?(?:autoFilter|filterColumn|filters|filter|customFilters|top10|dynamicFilter|colorFilter|iconFilter|dateGroupItem)\b[^>]*>",
    )
    .expect("valid regex");
    let mut sizes = XlsxSizes::default();
    let mut filter = crate::xlsx_filter::FilterScan::default();
    let mut print = PrintScan::default();
    let mut read = 0;
    let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
    let mut chunk = vec![0u8; 1 << 20];
    while limit.is_none_or(|l| read < l) {
        let n = match entry.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        read += n;
        buf.extend_from_slice(&chunk[..n]);
        let mut done = 0;
        for m in tag.find_iter(&buf) {
            if let Ok(t) = std::str::from_utf8(m.as_bytes()) {
                let name = t
                    .trim_start_matches(['<', '/'])
                    .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .next()
                    .unwrap_or("");
                let name = name.rsplit(':').next().unwrap_or(name);
                if crate::xlsx_filter::TAGS.contains(&name) {
                    filter.tag(t, name);
                } else if PrintScan::TAGS.contains(&name) {
                    print.tag(t, name);
                } else {
                    sizes.tag(t, &mut out.merges);
                }
            }
            done = m.end();
        }
        // keep only an unfinished tag at the end for the next chunk
        let keep_from = match buf[done..].iter().rposition(|&b| b == b'<') {
            Some(p) if buf.len() - (done + p) < 4096 => done + p,
            _ => buf.len(),
        };
        buf.drain(..keep_from);
    }
    out.layout = sizes.layout.finish();
    if limit.is_none() {
        out.filter = filter.finish();
        out.page_setup = print.finish();
    }
    out
}

/// Print settings of a sheet part: `pageSetUpPr` (fit to page on/off), `pageMargins`
/// and `pageSetup`.
#[derive(Default)]
struct PrintScan {
    fit_to_page: bool,
    margins: Option<[f32; 4]>,
    paper: Option<(f32, f32)>,
    landscape: bool,
    scale: Option<f32>,
    fit: (u32, u32),
    seen_setup: bool,
}

impl PrintScan {
    const TAGS: &[&str] = &["pageSetup", "pageMargins", "pageSetUpPr"];

    fn tag(&mut self, t: &str, name: &str) {
        use crate::frozen::attr;
        let num = |n: &str| {
            attr(t, n)
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
        };
        match name {
            "pageSetUpPr" => {
                self.fit_to_page = attr(t, "fitToPage").is_some_and(|v| v == "1" || v == "true");
            }
            "pageMargins" => {
                // inches; Excel's "normal" margins when one is missing
                let m = |n: &str, d: f64| {
                    let v = attr(t, n)
                        .and_then(|v| v.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v >= 0.0);
                    (v.map_or(d, |v| v.min(20.0)) * 72.0) as f32
                };
                self.margins = Some([
                    m("left", 0.7),
                    m("right", 0.7),
                    m("top", 0.75),
                    m("bottom", 0.75),
                ]);
            }
            _ => {
                // the first pageSetup is the sheet's; later ones belong to custom views
                if self.seen_setup {
                    return;
                }
                self.seen_setup = true;
                self.paper = num("paperSize").and_then(|n| paper(n as u32));
                self.landscape = attr(t, "orientation").is_some_and(|v| v == "landscape");
                self.scale = num("scale").map(|p| p / 100.0);
                let pages = |n: &str| num(n).map_or(1, |v| v.min(32767.0) as u32);
                self.fit = (pages("fitToWidth"), pages("fitToHeight"));
            }
        }
    }

    fn finish(self) -> crate::PageSetup {
        let mut out = crate::PageSetup::default();
        if let Some(p) = self.paper {
            out.paper = p;
        }
        if let Some(m) = self.margins {
            out.margins = m;
        }
        out.landscape = self.landscape;
        if let Some(s) = self.scale {
            out.scale = s;
        }
        if self.fit_to_page {
            out.fit = Some(self.fit);
        }
        out
    }
}

/// Portrait size in points of the common `paperSize` codes of SpreadsheetML.
fn paper(code: u32) -> Option<(f32, f32)> {
    Some(match code {
        1 => (612.0, 792.0),    // Letter
        5 => (612.0, 1008.0),   // Legal
        8 => (841.89, 1190.55), // A3
        9 => crate::A4,         // A4
        11 => (419.53, 595.28), // A5
        13 => (515.91, 728.5),  // B5 (JIS)
        _ => return None,
    })
}

/// Column widths and row heights collected from the tags of a sheet part.
struct XlsxSizes {
    layout: Layout,
    /// The sheet's default column width (characters) and row height (points).
    default_w: Option<f64>,
    default_h: f64,
}

impl Default for XlsxSizes {
    fn default() -> Self {
        XlsxSizes {
            layout: Layout::default(),
            default_w: None,
            default_h: 15.0,
        }
    }
}

impl XlsxSizes {
    fn tag(&mut self, t: &str, merges: &mut Vec<(CellPos, CellPos)>) {
        use crate::frozen::attr;
        let num = |name: &str| attr(t, name).and_then(|v| v.trim().parse::<f64>().ok());
        let yes = |name: &str| attr(t, name).is_some_and(|v| v == "1" || v == "true");
        let name = t[1..]
            .split(|c: char| c.is_whitespace())
            .next()
            .unwrap_or("");
        match name.rsplit(':').next().unwrap_or(name) {
            "mergeCell" => {
                if let Some((None, a, b)) = attr(t, "ref").and_then(|r| crate::parse_reference(&r))
                    && a != b
                {
                    merges.push((a, b));
                }
            }
            "sheetFormatPr" => {
                self.default_w = num("defaultColWidth");
                if let Some(h) = num("defaultRowHeight") {
                    self.default_h = h;
                }
            }
            "col" => {
                let (Some(min), Some(max), Some(w)) = (num("min"), num("max"), num("width")) else {
                    return;
                };
                let default = match self.default_w {
                    Some(d) => (w - d).abs() < 0.01,
                    // Excel's default column, as written by Excel and by libraries
                    None => (8.43..=9.15).contains(&w),
                };
                if yes("hidden") || default || min < 1.0 || max < min {
                    return;
                }
                let first = min.min(f64::from(u32::MAX)) as u32 - 1;
                let last = max.min(f64::from(u32::MAX)) as u32 - 1;
                self.layout.push_cols(first, last, chars_to_px(w));
            }
            _ => {
                // row: its height when it differs from the default (set by hand, or
                // grown by Excel for a bigger font)
                let (Some(r), Some(ht)) = (num("r"), num("ht")) else {
                    return;
                };
                if yes("hidden") || (ht - self.default_h).abs() < 0.1 || r < 1.0 {
                    return;
                }
                self.layout
                    .push_row(r.min(f64::from(u32::MAX)) as u32 - 1, points_to_px(ht));
            }
        }
    }
}
