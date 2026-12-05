//! AutoFilter in `.xlsx` files: reading the `autoFilter` of a sheet and writing it back
//! into a file the editing engine saved (the engine itself drops it).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;

use crate::frozen::attr;
use crate::{AutoFilter, Selection, column_name};

/// Filter value lists of a sheet's first `autoFilter`, collected tag by tag while the
/// sheet part is scanned (see `styles::xlsx_extras`).
#[derive(Default)]
pub(crate) struct FilterScan {
    filter: Option<AutoFilter>,
    /// Inside the `autoFilter` element.
    open: bool,
    /// The first `autoFilter` is complete; later ones (in custom views) are ignored.
    done: bool,
    /// Column being read and its values so far; `None` values = a condition we cannot
    /// show (custom, top 10, colour, date groups), so the column stays unfiltered.
    column: Option<(u32, Option<BTreeSet<String>>)>,
}

/// Tag names (without prefix) this scan handles.
pub(crate) const TAGS: &[&str] = &[
    "autoFilter",
    "filterColumn",
    "filters",
    "filter",
    "customFilters",
    "top10",
    "dynamicFilter",
    "colorFilter",
    "iconFilter",
    "dateGroupItem",
];

/// Tags inside `filterColumn` that ferrosheet's value list cannot express.
const CONDITIONS: &[&str] = &[
    "customFilters",
    "top10",
    "dynamicFilter",
    "colorFilter",
    "iconFilter",
    "dateGroupItem",
];

impl FilterScan {
    /// Feeds one tag `t` (`<name …>`, `<name …/>` or `</name>`) whose local name is `name`.
    pub(crate) fn tag(&mut self, t: &str, name: &str) {
        if self.done {
            return;
        }
        let closing = t.starts_with("</");
        let empty = t.ends_with("/>");
        match (name, closing) {
            ("autoFilter", false) => {
                let area = attr(t, "ref").and_then(|r| crate::parse_reference(&r));
                let Some((None, a, b)) = area else {
                    self.done = true;
                    return;
                };
                self.filter = Some(AutoFilter::new(Selection {
                    anchor: a,
                    cursor: b,
                }));
                self.open = !empty;
                self.done = empty;
            }
            ("autoFilter", true) => {
                self.finish_column();
                self.open = false;
                self.done = true;
            }
            _ if !self.open => {}
            ("filterColumn", false) => {
                self.finish_column();
                let id = attr(t, "colId").and_then(|v| v.trim().parse::<u32>().ok());
                if let Some(id) = id
                    && !empty
                {
                    self.column = Some((id, Some(BTreeSet::new())));
                }
            }
            ("filterColumn", true) => self.finish_column(),
            ("filters", false) => {
                if let Some((_, Some(values))) = &mut self.column
                    && attr(t, "blank").is_some_and(|v| v == "1" || v == "true")
                {
                    values.insert(String::new());
                }
            }
            ("filter", false) => {
                if let Some((_, Some(values))) = &mut self.column
                    && let Some(v) = attr(t, "val")
                {
                    let v = quick_xml::escape::unescape(&v)
                        .map(|v| v.into_owned())
                        .unwrap_or(v);
                    values.insert(v);
                }
            }
            (n, false) if CONDITIONS.contains(&n) => {
                if let Some((_, values)) = &mut self.column {
                    *values = None;
                }
            }
            _ => {}
        }
    }

    fn finish_column(&mut self) {
        let (Some((id, Some(values))), Some(f)) = (self.column.take(), &mut self.filter) else {
            return;
        };
        let (c0, c1) = f.col_range();
        let Some(col) = c0.checked_add(id).filter(|&c| c <= c1) else {
            return;
        };
        // An empty list would hide every row; Excel never writes one.
        if !values.is_empty() {
            f.columns.insert(col, values);
        }
    }

    pub(crate) fn finish(mut self) -> Option<AutoFilter> {
        self.finish_column();
        self.filter
    }
}

/// The AutoFilter of sheet `idx` of the `.xlsx` at `path`, if it has one.
pub fn xlsx_filter(path: &Path, idx: usize) -> Option<AutoFilter> {
    crate::styles::xlsx_extras(path, idx, None).filter
}

/// What saving writes for one sheet: its filter and the rows it hides.
pub struct SheetFilter<'a> {
    /// `None` when the filter was turned off: only `shown` applies then.
    pub filter: Option<&'a AutoFilter>,
    /// Rows (0-based) to hide.
    pub hidden: &'a BTreeSet<u32>,
    /// Rows (inclusive range) a filter may have hidden in the file: those not in
    /// `hidden` are shown again (the engine keeps the hidden rows it read).
    pub shown: Option<(u32, u32)>,
}

/// Adds the filters to the `.xlsx` at `path` (written by the editing engine, which has
/// none): an `autoFilter` element per sheet, its hidden rows and the hidden
/// `_xlnm._FilterDatabase` name Excel keeps for it. `filters[i]` is for the `i`-th
/// sheet; `names[i]` is its name.
pub fn write_filters(
    path: &Path,
    names: &[String],
    filters: &[Option<SheetFilter>],
) -> Result<(), String> {
    if filters.iter().all(Option::is_none) {
        return Ok(());
    }
    let (_, parts) = crate::frozen::sheet_parts(path).ok_or("cannot read the saved file")?;
    let mut changed: BTreeMap<String, String> = BTreeMap::new();
    let mut defined = String::new();
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut zip =
        zip::ZipArchive::new(std::io::Cursor::new(&bytes[..])).map_err(|e| e.to_string())?;
    for (i, f) in filters.iter().enumerate() {
        let (Some(f), Some(Some(part))) = (f, parts.get(i)) else {
            continue;
        };
        let xml = read_part(&mut zip, part)?;
        changed.insert(part.clone(), sheet_with_filter(&xml, f)?);
        let Some(filter) = f.filter else { continue };
        let name = names.get(i).ok_or("sheet name missing")?;
        defined.push_str(&format!(
            r#"<definedName name="_xlnm._FilterDatabase" localSheetId="{i}" hidden="1">{}</definedName>"#,
            quick_xml::escape::escape(format!(
                "'{}'!{}",
                name.replace('\'', "''"),
                abs_ref(filter)
            ))
        ));
    }
    let workbook = read_part(&mut zip, "xl/workbook.xml")?;
    changed.insert(
        "xl/workbook.xml".into(),
        workbook_with_names(&workbook, &defined)?,
    );

    let tmp = path.with_extension("ferrosheet-filter.xlsx");
    let result = (|| -> Result<(), String> {
        let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut out = zip::ZipWriter::new(std::io::BufWriter::new(file));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for i in 0..zip.len() {
            let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            match changed.get(&name) {
                Some(xml) => {
                    drop(entry);
                    out.start_file(name, options).map_err(|e| e.to_string())?;
                    out.write_all(xml.as_bytes()).map_err(|e| e.to_string())?;
                }
                None => out.raw_copy_file(entry).map_err(|e| e.to_string())?,
            }
        }
        out.finish().map_err(|e| e.to_string())?;
        Ok(())
    })();
    match result {
        Ok(()) => std::fs::rename(&tmp, path).map_err(|e| e.to_string()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn read_part<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<String, String> {
    let mut s = String::new();
    zip.by_name(name)
        .map_err(|e| e.to_string())?
        .read_to_string(&mut s)
        .map_err(|e| e.to_string())?;
    Ok(s)
}

/// `A1:D10` for the filter's range.
fn plain_ref(f: &AutoFilter) -> String {
    let (tl, br) = f.area.bounds();
    format!(
        "{}{}:{}{}",
        column_name(tl.col),
        tl.row + 1,
        column_name(br.col),
        br.row + 1
    )
}

/// `$A$1:$D$10` for the filter's range.
fn abs_ref(f: &AutoFilter) -> String {
    let (tl, br) = f.area.bounds();
    format!(
        "${}${}:${}${}",
        column_name(tl.col),
        tl.row + 1,
        column_name(br.col),
        br.row + 1
    )
}

/// The `autoFilter` element for `f`.
fn element(f: &AutoFilter) -> String {
    let mut s = format!(r#"<autoFilter ref="{}""#, plain_ref(f));
    if f.columns.is_empty() {
        s.push_str("/>");
        return s;
    }
    s.push('>');
    let (c0, _) = f.col_range();
    for (col, values) in &f.columns {
        s.push_str(&format!(r#"<filterColumn colId="{}"><filters"#, col - c0));
        if values.contains("") {
            s.push_str(r#" blank="1""#);
        }
        s.push('>');
        for v in values.iter().filter(|v| !v.is_empty()) {
            s.push_str(&format!(
                r#"<filter val="{}"/>"#,
                quick_xml::escape::escape(v.as_str())
            ));
        }
        s.push_str("</filters></filterColumn>");
    }
    s.push_str("</autoFilter>");
    s
}

/// The sheet part `xml` with `f`'s rows hidden and its `autoFilter` in place (after the
/// cell data and the elements the schema puts before it).
fn sheet_with_filter(xml: &str, f: &SheetFilter) -> Result<String, String> {
    let (start, end) = sheet_data(xml).ok_or("sheet has no cell data")?;
    let mut out = String::with_capacity(xml.len() + 256);
    out.push_str(&xml[..start]);
    out.push_str(&hide_rows(&xml[start..end], f.hidden, f.shown));
    let rest = &xml[end..];
    let Some(filter) = f.filter else {
        out.push_str(rest);
        return Ok(out);
    };
    let after = skip_elements(
        rest,
        &[
            "sheetCalcPr",
            "sheetProtection",
            "protectedRanges",
            "scenarios",
        ],
    );
    out.push_str(&rest[..after]);
    out.push_str(&element(filter));
    out.push_str(&rest[after..]);
    Ok(out)
}

/// Byte range of the `sheetData` element.
fn sheet_data(xml: &str) -> Option<(usize, usize)> {
    let start = xml.find("<sheetData")?;
    let open_end = start + xml[start..].find('>')? + 1;
    if xml[..open_end].ends_with("/>") {
        return Some((start, open_end));
    }
    let close = open_end + xml[open_end..].find("</sheetData>")? + "</sheetData>".len();
    Some((start, close))
}

/// Length of the leading run of elements named in `names` (with whitespace) in `xml`.
fn skip_elements(xml: &str, names: &[&str]) -> usize {
    let mut pos = 0;
    loop {
        let rest = &xml[pos..];
        let trimmed = rest.trim_start();
        let lead = rest.len() - trimmed.len();
        let Some(name) = names.iter().find(|n| {
            trimmed
                .strip_prefix('<')
                .and_then(|t| t.strip_prefix(**n))
                .is_some_and(|t| t.starts_with([' ', '/', '>']))
        }) else {
            return pos;
        };
        let Some(gt) = trimmed.find('>') else {
            return pos;
        };
        let len = if trimmed[..=gt].ends_with("/>") {
            gt + 1
        } else {
            let close = format!("</{name}>");
            match trimmed.find(&close) {
                Some(c) => c + close.len(),
                None => return pos,
            }
        };
        pos += lead + len;
    }
}

/// The `sheetData` element with `hidden="1"` on the rows in `hidden` (0-based); rows
/// that have no element get an empty one. Rows in `shown` but not in `hidden` lose
/// their `hidden` attribute.
fn hide_rows(data: &str, hidden: &BTreeSet<u32>, shown: Option<(u32, u32)>) -> String {
    if hidden.is_empty() && shown.is_none() {
        return data.to_owned();
    }
    let hidden_attr = regex::Regex::new(r#"\s+hidden\s*=\s*"[^"]*""#).expect("valid regex");
    let re = regex::Regex::new(r"<row\b[^>]*>").expect("valid regex");
    let mut out = String::with_capacity(data.len() + hidden.len() * 24);
    let mut missing = hidden.iter().copied().peekable();
    let mut last = 0;
    let empty_row = |r: u32| format!(r#"<row r="{}" hidden="1"/>"#, r + 1);
    for m in re.find_iter(data) {
        let tag = m.as_str();
        let Some(r) = attr(tag, "r")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .and_then(|r| r.checked_sub(1))
        else {
            // Rows without numbers: positions unknown, leave the data as it is.
            return data.to_owned();
        };
        out.push_str(&data[last..m.start()]);
        while let Some(&h) = missing.peek().filter(|&&h| h < r) {
            out.push_str(&empty_row(h));
            missing.next();
        }
        if missing.peek() == Some(&r) {
            missing.next();
            if attr(tag, "hidden").is_some() {
                out.push_str(tag);
            } else {
                let at = tag.len() - if tag.ends_with("/>") { 2 } else { 1 };
                out.push_str(&tag[..at]);
                out.push_str(r#" hidden="1""#);
                out.push_str(&tag[at..]);
            }
        } else if shown.is_some_and(|(a, b)| (a..=b).contains(&r)) {
            out.push_str(&hidden_attr.replace(tag, ""));
        } else {
            out.push_str(tag);
        }
        last = m.end();
    }
    let rest = &data[last..];
    let (body, close) = match rest.rfind("</sheetData>") {
        Some(p) => (&rest[..p], &rest[p..]),
        // `<sheetData/>`: open it to add rows
        None => {
            let tail: String = missing.map(empty_row).collect();
            if tail.is_empty() {
                return out + rest;
            }
            let open = rest.trim_end_matches("/>");
            return format!("{out}{open}>{tail}</sheetData>");
        }
    };
    out.push_str(body);
    for h in missing {
        out.push_str(&empty_row(h));
    }
    out.push_str(close);
    out
}

/// `workbook.xml` with `names` (already `definedName` elements) added, replacing any
/// filter names it had.
fn workbook_with_names(xml: &str, names: &str) -> Result<String, String> {
    let re = regex::Regex::new(
        r#"<definedName\b[^>]*name="_xlnm\._FilterDatabase"[^>]*>[^<]*</definedName>"#,
    )
    .expect("valid regex");
    let xml = re.replace_all(xml, "");
    if let Some(p) = xml.find("</definedNames>") {
        return Ok(format!("{}{names}{}", &xml[..p], &xml[p..]));
    }
    if let Some(p) = xml.find("<definedNames/>") {
        return Ok(format!(
            "{}<definedNames>{names}</definedNames>{}",
            &xml[..p],
            &xml[p + "<definedNames/>".len()..]
        ));
    }
    let p = xml.find("</sheets>").ok_or("workbook has no sheet list")? + "</sheets>".len();
    Ok(format!(
        "{}<definedNames>{names}</definedNames>{}",
        &xml[..p],
        &xml[p..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CellPos;

    fn scan(xml: &str) -> Option<AutoFilter> {
        let re = regex::Regex::new(r"</?(\w+)\b[^>]*>").unwrap();
        let mut s = FilterScan::default();
        for c in re.captures_iter(xml) {
            if TAGS.contains(&&c[1]) {
                s.tag(&c[0], &c[1]);
            }
        }
        s.finish()
    }

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn value_lists_are_read_and_conditions_skipped() {
        let f = scan(
            r#"<autoFilter ref="B2:E9"><filterColumn colId="1"><filters blank="1"><filter val="a &amp; b"/><filter val="c"/></filters></filterColumn><filterColumn colId="2"><customFilters><customFilter operator="greaterThan" val="3"/></customFilters></filterColumn><filterColumn colId="9"><filters><filter val="x"/></filters></filterColumn></autoFilter><customSheetViews><customSheetView><autoFilter ref="A1:A2"/></customSheetView></customSheetViews>"#,
        )
        .unwrap();
        assert_eq!(f.area.bounds(), (CellPos::new(1, 1), CellPos::new(8, 4)));
        assert_eq!(f.columns.len(), 1);
        assert_eq!(f.columns[&2], set(&["", "a & b", "c"]));
    }

    #[test]
    fn filter_without_columns_and_broken_refs() {
        let f = scan(r#"<autoFilter ref="A1:C3"/>"#).unwrap();
        assert!(f.columns.is_empty());
        assert!(scan(r#"<autoFilter ref="nonsense"/>"#).is_none());
        assert!(scan(r#"<autoFilter/>"#).is_none());
        assert!(scan("<sheetData/>").is_none());
    }

    #[test]
    fn rows_are_hidden_and_missing_rows_added() {
        let data = r#"<sheetData><row r="1"><c r="A1"/></row><row r="3" spans="1:2"><c r="A3"/></row><row r="5"/></sheetData>"#;
        let hidden: BTreeSet<u32> = [1, 2, 4, 6].into();
        assert_eq!(
            hide_rows(data, &hidden, None),
            r#"<sheetData><row r="1"><c r="A1"/></row><row r="2" hidden="1"/><row r="3" spans="1:2" hidden="1"><c r="A3"/></row><row r="5" hidden="1"/><row r="7" hidden="1"/></sheetData>"#
        );
        let data = r#"<sheetData><row r="1" hidden="1"/><row r="2" hidden="1"/><row r="3" hidden="1" ht="9"/><row r="9" hidden="1"/></sheetData>"#;
        assert_eq!(
            hide_rows(data, &[1].into(), Some((1, 2))),
            r#"<sheetData><row r="1" hidden="1"/><row r="2" hidden="1"/><row r="3" ht="9"/><row r="9" hidden="1"/></sheetData>"#
        );
        assert_eq!(
            hide_rows("<sheetData/>", &[0].into(), None),
            r#"<sheetData><row r="1" hidden="1"/></sheetData>"#
        );
    }

    #[test]
    fn element_goes_after_protection() {
        let mut f = AutoFilter::new(Selection {
            anchor: CellPos::new(0, 0),
            cursor: CellPos::new(3, 1),
        });
        f.columns.insert(1, set(&["", "<x>"]));
        let hidden = BTreeSet::new();
        let xml = r#"<worksheet><sheetData></sheetData><sheetProtection sheet="1"/><mergeCells/></worksheet>"#;
        let out = sheet_with_filter(
            xml,
            &SheetFilter {
                filter: Some(&f),
                hidden: &hidden,
                shown: None,
            },
        )
        .unwrap();
        assert_eq!(
            out,
            r#"<worksheet><sheetData></sheetData><sheetProtection sheet="1"/><autoFilter ref="A1:B4"><filterColumn colId="1"><filters blank="1"><filter val="&lt;x&gt;"/></filters></filterColumn></autoFilter><mergeCells/></worksheet>"#
        );
    }

    #[test]
    fn filter_names_replace_old_ones() {
        let names = r#"<definedName name="_xlnm._FilterDatabase" localSheetId="0" hidden="1">'S'!$A$1:$B$2</definedName>"#;
        let wb = r#"<workbook><sheets><sheet/></sheets></workbook>"#;
        assert_eq!(
            workbook_with_names(wb, names).unwrap(),
            format!(
                "<workbook><sheets><sheet/></sheets><definedNames>{names}</definedNames></workbook>"
            )
        );
        let wb = r#"<workbook><sheets/><definedNames><definedName name="x">1</definedName><definedName name="_xlnm._FilterDatabase" hidden="1">old</definedName></definedNames></workbook>"#;
        assert_eq!(
            workbook_with_names(wb, names).unwrap(),
            format!(
                r#"<workbook><sheets/><definedNames><definedName name="x">1</definedName>{names}</definedNames></workbook>"#
            )
        );
    }
}
