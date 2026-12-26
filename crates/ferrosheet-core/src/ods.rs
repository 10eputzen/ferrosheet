//! Cell formats, merged cells, column widths and row heights of `.ods` files. calamine
//! reads only the values, so this parses the styles and the sheet's table itself.

use std::collections::HashMap;
use std::io::{BufReader, Read};
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::layout::{Layout, MAX_COLS};
use crate::sheet::FileStyles;
use crate::styles::Palette;
use crate::{CellPos, CellStyle, HAlign};

/// Parent styles followed at most (a loop in a broken file ends here).
const MAX_DEPTH: usize = 16;

/// What an `.ods` sheet looks like beyond its values.
#[derive(Default)]
pub(crate) struct OdsLook {
    pub styles: FileStyles,
    pub merges: Vec<(CellPos, CellPos)>,
    pub layout: Layout,
}

/// The look of sheet `idx` (in document order), for a sheet of `rows` × `cols` cells.
/// `None` when the file cannot be read.
pub(crate) fn read(path: &Path, idx: usize, rows: u32, cols: u32) -> Option<OdsLook> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).ok()?;
    let mut styles = Styles::default();
    if let Ok(entry) = zip.by_name("styles.xml") {
        styles.read(entry);
    }
    let entry = zip.by_name("content.xml").ok()?;
    Some(Body::new(styles, idx, rows, cols).read(entry))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Family {
    Cell,
    Column,
    Row,
    Other,
}

/// One style as the file declares it; `None` = inherited from the parent.
#[derive(Clone, Default)]
struct Style {
    parent: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    /// `Some(None)`: the automatic (theme) text colour.
    color: Option<Option<[u8; 3]>>,
    /// `Some(None)`: transparent.
    fill: Option<Option<[u8; 3]>>,
    /// Points.
    size: Option<f64>,
    align: Option<Option<HAlign>>,
    /// Name of the number format.
    format: Option<String>,
    /// Pixels.
    width: Option<f64>,
    height: Option<f64>,
    optimal_height: bool,
}

#[derive(Default)]
struct Styles {
    by_name: HashMap<(Family, String), Style>,
    /// The document's default cell style (`style:default-style`).
    default_cell: Style,
    /// Number formats.
    formats: HashMap<String, Format>,
}

impl Styles {
    fn read(&mut self, part: impl Read) {
        self.read_until(&mut Reader::from_reader(BufReader::new(part)), None);
    }

    /// Reads `style:style` and `style:default-style` elements until the element `stop`
    /// ends (or the part, without one).
    fn read_until<R: std::io::BufRead>(&mut self, xml: &mut Reader<R>, stop: Option<&str>) {
        let mut buf = Vec::new();
        let mut current: Option<(Family, Option<String>, Style)> = None;
        let mut format: Option<(String, Format)> = None;
        loop {
            let (e, empty) = match xml.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => (e, false),
                Ok(Event::Empty(e)) => (e, true),
                Ok(Event::End(e)) => {
                    let name = e.local_name();
                    if Some(name.as_ref()) == stop {
                        return;
                    }
                    if matches!(name.as_ref(), "style" | "default-style") {
                        self.finish(current.take());
                    }
                    if FORMATS.contains(&name.as_ref()) {
                        self.formats.extend(format.take());
                    } else if let Some((_, f)) = &mut format {
                        f.text = Text::None;
                    }
                    buf.clear();
                    continue;
                }
                Ok(Event::Eof) | Err(_) => return,
                Ok(Event::Text(t)) => {
                    if let Some((_, f)) = &mut format {
                        f.push_text(&t);
                    }
                    buf.clear();
                    continue;
                }
                Ok(_) => {
                    buf.clear();
                    continue;
                }
            };
            match e.local_name().as_ref() {
                tag if FORMATS.contains(&tag) => {
                    let percent = tag == "percentage-style";
                    let new = Format {
                        percent,
                        ..Format::default()
                    };
                    format = attr(&e, "name").map(|n| (n, new)).filter(|_| !empty);
                }
                tag @ ("style" | "default-style") => {
                    let family = match attr(&e, "family").as_deref() {
                        Some("table-cell") => Family::Cell,
                        Some("table-column") => Family::Column,
                        Some("table-row") => Family::Row,
                        _ => Family::Other,
                    };
                    let name = (tag == "style").then(|| attr(&e, "name")).flatten();
                    let style = Style {
                        parent: attr(&e, "parent-style-name"),
                        format: attr(&e, "data-style-name"),
                        ..Style::default()
                    };
                    current = Some((family, name, style));
                    if empty {
                        self.finish(current.take());
                    }
                }
                tag => {
                    if let Some((_, _, style)) = &mut current {
                        properties(tag, &e, style);
                    } else if let Some((_, f)) = &mut format {
                        f.element(tag, &e, empty);
                    }
                }
            }
            buf.clear();
        }
    }

    fn finish(&mut self, done: Option<(Family, Option<String>, Style)>) {
        match done {
            Some((Family::Cell, None, style)) => self.default_cell = style,
            Some((family, Some(name), style)) if family != Family::Other => {
                self.by_name.insert((family, name), style);
            }
            _ => {}
        }
    }

    /// The style `name` with everything it inherits filled in.
    fn resolve(&self, family: Family, name: &str) -> Style {
        let mut out = Style::default();
        let mut next = Some(name.to_owned());
        for _ in 0..MAX_DEPTH {
            let Some(s) = next.take().and_then(|n| self.by_name.get(&(family, n))) else {
                break;
            };
            inherit(&mut out, s);
            next = s.parent.clone();
        }
        if family == Family::Cell {
            inherit(&mut out, &self.default_cell);
        }
        out
    }
}

/// The elements that hold a number format; dates and times are values of their own.
const FORMATS: [&str; 4] = [
    "number-style",
    "currency-style",
    "percentage-style",
    "text-style",
];

/// A number format, turned into the code Excel has for it.
#[derive(Default)]
struct Format {
    code: String,
    /// Other formats for some numbers: condition (`>=0`) and name.
    maps: Vec<(String, String)>,
    percent: bool,
    /// Has something there is no code for.
    unknown: bool,
    text: Text,
}

/// What the text that comes next in a number format is.
#[derive(Default, PartialEq)]
enum Text {
    #[default]
    None,
    Literal,
}

impl Format {
    fn element(&mut self, tag: &str, e: &BytesStart, empty: bool) {
        let count = |name: &str| attr(e, name)?.trim().parse::<usize>().ok();
        // more is no real format, see `NumFmt::parse`
        let digits = |n: usize, c: &str| c.repeat(n.min(100));
        match tag {
            "text" | "currency-symbol" if !empty => self.text = Text::Literal,
            "number" | "scientific-number" => {
                let Some(places) = count("decimal-places") else {
                    self.code.push_str("General");
                    return;
                };
                let int = count("min-integer-digits").unwrap_or(0);
                let mut whole = digits(int, "0");
                if int == 0 {
                    whole.push('#');
                }
                if attr(e, "grouping").as_deref() == Some("true") {
                    whole.insert_str(0, "#,");
                    let missing = 3usize.saturating_sub(int.max(1));
                    whole.insert_str(2, &"#".repeat(missing));
                }
                self.code.push_str(&whole);
                if places > 0 {
                    let fixed = count("min-decimal-places").unwrap_or(places).min(places);
                    self.code.push('.');
                    self.code.push_str(&digits(fixed, "0"));
                    self.code.push_str(&digits(places - fixed, "#"));
                }
                if tag == "scientific-number" {
                    self.code.push_str("E+");
                    let exponent = count("min-exponent-digits").unwrap_or(1);
                    self.code.push_str(&digits(exponent.max(1), "0"));
                }
                match attr(e, "display-factor").as_deref() {
                    None | Some("1") => {}
                    Some("1000") => self.code.push(','),
                    Some("1000000") => self.code.push_str(",,"),
                    _ => self.unknown = true,
                }
            }
            "text-content" => self.code.push('@'),
            "map" => {
                let condition = attr(e, "condition").unwrap_or_default();
                let condition = condition.replace("&lt;", "<").replace("&gt;", ">");
                match (
                    condition.strip_prefix("value()"),
                    attr(e, "apply-style-name"),
                ) {
                    (Some(c), Some(name)) => {
                        self.maps.push((c.replace("!=", "<>"), name));
                    }
                    _ => self.unknown = true,
                }
            }
            "text" | "currency-symbol" | "text-properties" | "fill-character" => {}
            _ => self.unknown = true,
        }
    }

    fn push_text(&mut self, text: &str) {
        if self.text == Text::None {
            return;
        }
        for c in text.chars() {
            if !(self.percent && c == '%') {
                self.code.push('\\');
            }
            self.code.push(c);
        }
    }
}

impl Styles {
    /// The code of the number format `name`.
    fn code(&self, name: &str) -> Option<String> {
        let format = self.formats.get(name).filter(|f| !f.unknown)?;
        let mut code = String::new();
        for (condition, name) in &format.maps {
            let part = self.formats.get(name).filter(|f| !f.unknown)?;
            code.push_str(&format!("[{condition}]{};", part.code));
        }
        code.push_str(&format.code);
        Some(code)
    }
}

/// Fills what `out` leaves open from `from`.
fn inherit(out: &mut Style, from: &Style) {
    out.bold = out.bold.or(from.bold);
    out.italic = out.italic.or(from.italic);
    out.color = out.color.or(from.color);
    out.fill = out.fill.or(from.fill);
    out.size = out.size.or(from.size);
    out.align = out.align.or(from.align);
    out.format = out.format.take().or_else(|| from.format.clone());
    out.width = out.width.or(from.width);
    if out.height.is_none() {
        out.height = from.height;
        out.optimal_height = from.optimal_height;
    }
}

/// Reads one properties element of a style.
fn properties(tag: &str, e: &BytesStart, s: &mut Style) {
    match tag {
        "table-cell-properties" => {
            if let Some(bg) = attr(e, "background-color") {
                s.fill = Some(color(&bg));
            }
        }
        "text-properties" => {
            if let Some(w) = attr(e, "font-weight") {
                s.bold = Some(w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600));
            }
            if let Some(st) = attr(e, "font-style") {
                s.italic = Some(st == "italic" || st == "oblique");
            }
            if attr(e, "use-window-font-color").as_deref() == Some("true") {
                s.color = Some(None);
            } else if let Some(c) = attr(e, "color") {
                s.color = Some(color(&c));
            }
            if let Some(size) = attr(e, "font-size").and_then(|v| length_px(&v)) {
                s.size = Some(size * 72.0 / 96.0);
            }
        }
        "paragraph-properties" => {
            if let Some(a) = attr(e, "text-align") {
                s.align = Some(match a.as_str() {
                    "start" | "left" => Some(HAlign::Left),
                    "center" => Some(HAlign::Center),
                    "end" | "right" => Some(HAlign::Right),
                    _ => None,
                });
            }
        }
        "table-column-properties" => {
            s.width = attr(e, "column-width").and_then(|v| length_px(&v));
        }
        "table-row-properties" => {
            s.height = attr(e, "row-height").and_then(|v| length_px(&v));
            s.optimal_height = attr(e, "use-optimal-row-height").as_deref() == Some("true");
        }
        _ => {}
    }
}

/// The attribute with local name `name`.
fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(|a| a.value.into_owned())
}

fn num_attr(e: &BytesStart, name: &str) -> u32 {
    attr(e, name)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(1)
        .max(1)
}

/// `#rrggbb`; anything else (e.g. `transparent`) is no colour.
fn color(v: &str) -> Option<[u8; 3]> {
    let hex = v
        .strip_prefix('#')
        .filter(|h| h.len() == 6 && h.is_ascii())?;
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// A length such as `2.258cm` or `0.178in` in pixels (96 dpi).
fn length_px(v: &str) -> Option<f64> {
    let v = v.trim();
    let split = v.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(v.len());
    let n: f64 = v[..split].parse().ok().filter(|n: &f64| n.is_finite())?;
    let per_unit = match &v[split..] {
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "px" => 1.0,
        _ => return None,
    };
    Some(n * per_unit)
}

/// Walks the cells of one table of `content.xml`.
struct Body {
    styles: Styles,
    idx: usize,
    rows: u32,
    cols: u32,
    /// Cell look per cell style name, `None` for styles that look like the default.
    looks: HashMap<String, u16>,
    palette: Palette,
    ids: Vec<u16>,
    merges: Vec<(CellPos, CellPos)>,
    layout: Layout,
    /// Font size the document shows when a cell sets none (points).
    base_size: Option<f64>,
    /// Column ranges with their default cell style.
    col_styles: Vec<(u32, u32, String)>,
    /// Column ranges with their width (pixels), and how many columns use each width.
    col_widths: Vec<(u32, u32, f64)>,
}

impl Body {
    fn new(styles: Styles, idx: usize, rows: u32, cols: u32) -> Body {
        let base_size = styles.resolve(Family::Cell, "Default").size;
        Body {
            styles,
            idx,
            rows,
            cols,
            looks: HashMap::new(),
            palette: Palette::new(),
            ids: Vec::new(),
            merges: Vec::new(),
            layout: Layout::default(),
            base_size,
            col_styles: Vec::new(),
            col_widths: Vec::new(),
        }
    }

    fn read(mut self, part: impl Read) -> OdsLook {
        let mut xml = Reader::from_reader(BufReader::new(part));
        let mut buf = Vec::new();
        let mut tables = 0usize;
        // nesting of tables inside the one we read (sub-tables in cells are skipped)
        let mut depth = 0u32;
        let mut inside = false;
        let mut col = 0u32;
        let mut row = 0u32;
        // the row being read: how often it repeats and its default cell style
        let mut row_rep = 1u32;
        let mut row_style: Option<String> = None;
        let mut in_row = false;
        loop {
            let (e, empty) = match xml.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => (e, false),
                Ok(Event::Empty(e)) => (e, true),
                Ok(Event::End(e)) => {
                    match e.local_name().as_ref() {
                        "table" if inside => {
                            if depth == 0 {
                                break;
                            }
                            depth -= 1;
                        }
                        "table-row" if inside && depth == 0 && in_row => {
                            row = row.saturating_add(row_rep);
                            in_row = false;
                        }
                        _ => {}
                    }
                    buf.clear();
                    continue;
                }
                Ok(Event::Eof) | Err(_) => break,
                Ok(_) => {
                    buf.clear();
                    continue;
                }
            };
            let name = e.local_name();
            let tag = name.as_ref();
            if !inside {
                match tag {
                    "automatic-styles" if !empty => {
                        self.styles.read_until(&mut xml, Some("automatic-styles"))
                    }
                    "table" => {
                        if tables == self.idx {
                            inside = !empty;
                            if empty {
                                break;
                            }
                        }
                        tables += 1;
                    }
                    _ => {}
                }
                buf.clear();
                continue;
            }
            if tag == "table" {
                if !empty {
                    depth += 1;
                }
            } else if depth == 0 && tag == "table-column" {
                let n = num_attr(&e, "number-columns-repeated");
                let last = col.saturating_add(n - 1).min(MAX_COLS - 1);
                if col < MAX_COLS && !hidden(&e) {
                    if let Some(s) = attr(&e, "default-cell-style-name") {
                        self.col_styles.push((col, last, s));
                    }
                    let width = attr(&e, "style-name")
                        .and_then(|s| self.styles.resolve(Family::Column, &s).width);
                    if let Some(w) = width {
                        self.col_widths.push((col, last, w));
                    }
                }
                col = col.saturating_add(n);
            } else if depth == 0 && tag == "table-row" {
                row_rep = num_attr(&e, "number-rows-repeated");
                row_style = attr(&e, "default-cell-style-name");
                col = 0;
                in_row = !empty;
                if !hidden(&e)
                    && let Some(s) = attr(&e, "style-name")
                {
                    let st = self.styles.resolve(Family::Row, &s);
                    if let (Some(h), false) = (st.height, st.optimal_height) {
                        for r in row..row.saturating_add(row_rep).min(self.rows) {
                            self.layout.push_row(r, h.round());
                        }
                    }
                }
                if empty {
                    row = row.saturating_add(row_rep);
                }
            } else if depth == 0 && in_row && (tag == "table-cell" || tag == "covered-table-cell") {
                let n = num_attr(&e, "number-columns-repeated");
                if tag == "table-cell" {
                    let style = attr(&e, "style-name").or_else(|| row_style.clone());
                    self.cells(row, row_rep, col, n, style.as_deref());
                    let (cs, rs) = (
                        num_attr(&e, "number-columns-spanned"),
                        num_attr(&e, "number-rows-spanned"),
                    );
                    if (cs > 1 || rs > 1) && row < self.rows && col < self.cols {
                        self.merges.push((
                            CellPos::new(row, col),
                            CellPos::new(row.saturating_add(rs - 1), col.saturating_add(cs - 1)),
                        ));
                    }
                }
                col = col.saturating_add(n);
            }
            buf.clear();
        }
        self.finish()
    }

    /// Gives `n` cells from (`row`, `col`), repeated over `rep` rows, their style.
    fn cells(&mut self, row: u32, rep: u32, col: u32, n: u32, style: Option<&str>) {
        let r_end = row.saturating_add(rep).min(self.rows);
        let c_end = col.saturating_add(n).min(self.cols);
        if row >= r_end || col >= c_end {
            return;
        }
        for c in col..c_end {
            // cells without a style of their own take their column's
            let name = match style {
                Some(s) => s.to_owned(),
                None => match self
                    .col_styles
                    .iter()
                    .find(|(a, b, _)| (*a..=*b).contains(&c))
                {
                    Some((_, _, s)) => s.clone(),
                    None => continue,
                },
            };
            let id = self.look(&name);
            if id == 0 {
                continue;
            }
            if self.ids.is_empty() {
                self.ids = vec![0; self.rows as usize * self.cols as usize];
            }
            for r in row..r_end {
                self.ids[r as usize * self.cols as usize + c as usize] = id;
            }
        }
    }

    /// Palette id of cell style `name`.
    fn look(&mut self, name: &str) -> u16 {
        if let Some(&id) = self.looks.get(name) {
            return id;
        }
        let s = self.styles.resolve(Family::Cell, name);
        let size = s
            .size
            .filter(|&p| p > 0.0 && self.base_size.is_none_or(|b| (p - b).abs() > 0.05))
            .map(|p| (p * 10.0).round().min(4090.0) as u16)
            .filter(|&s| s != 110); // as for xlsx: 11 pt is what an unsized cell shows
        let look = CellStyle {
            bold: s.bold.unwrap_or(false),
            italic: s.italic.unwrap_or(false),
            color: s.color.flatten().filter(|&c| c != [0, 0, 0]),
            fill: s.fill.flatten().filter(|&c| c != [255, 255, 255]),
            size,
            align: s.align.flatten(),
        };
        let code = s.format.and_then(|f| self.styles.code(&f));
        let id = self.palette.id(look, code.as_deref().unwrap_or_default());
        self.looks.insert(name.to_owned(), id);
        id
    }

    fn finish(mut self) -> OdsLook {
        // the width most columns have is the sheet's default and stays ours
        let mut counts: HashMap<u64, u64> = HashMap::new();
        for &(a, b, w) in &self.col_widths {
            *counts.entry(w.to_bits()).or_default() += u64::from(b - a) + 1;
        }
        let default = counts.into_iter().max_by_key(|&(_, n)| n).map(|(w, _)| w);
        for &(a, b, w) in &self.col_widths {
            if Some(w.to_bits()) != default {
                self.layout.push_cols(a, b, w.round());
            }
        }
        OdsLook {
            styles: self.palette.finish(self.ids),
            merges: self.merges,
            layout: self.layout.finish(),
        }
    }
}

fn hidden(e: &BytesStart) -> bool {
    matches!(
        attr(e, "visibility").as_deref(),
        Some("collapse" | "filter")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_and_colours() {
        assert_eq!(length_px("1in"), Some(96.0));
        assert_eq!(length_px("2.54cm"), Some(96.0));
        assert_eq!(length_px("15pt"), Some(20.0));
        assert_eq!(length_px("3furlong"), None);
        assert_eq!(length_px("in"), None);
        assert_eq!(color("#00796b"), Some([0x00, 0x79, 0x6B]));
        assert_eq!(color("transparent"), None);
        assert_eq!(color("#ü0000"), None);
    }
}
