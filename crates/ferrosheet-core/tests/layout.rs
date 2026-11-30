//! Column widths and row heights read from the file.

use std::path::{Path, PathBuf};

use ferrosheet_core::{Locale, PREVIEW_ROWS, Workbook};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn tmp(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(dir).unwrap();
    dir.join(name)
}

/// The formats fixture: column A 30 characters wide, B 12, the rest default; row 1
/// 30 pt high, row 4 24 pt; on the second sheet column B 20 characters. `cols` are the
/// pixels of those three widths as the file's program measures them.
fn check_formats_layout(file: &str, cols: [f32; 3]) {
    let mut wb = Workbook::open(&fixture(file), Locale::German).unwrap();
    let s = wb.load_sheet(0).unwrap();
    let l = s.layout();
    assert_eq!(l.col_width(0), Some(cols[0]), "{file}");
    assert_eq!(l.col_width(1), Some(cols[1]), "{file}");
    assert_eq!(l.col_width(2), None, "{file}");
    assert_eq!(l.col_width(100), None, "{file}");
    assert_eq!(l.row_height(0), Some(40.0), "{file}");
    assert_eq!(l.row_height(3), Some(32.0), "{file}");
    assert_eq!(l.rows.len(), 2, "{file}: {:?}", l.rows);
    let s = wb.load_sheet(1).unwrap();
    assert_eq!(s.layout().cols, [(1, 1, cols[2])], "{file}");
    assert!(s.layout().rows.is_empty(), "{file}");
}

#[test]
fn xlsx_written_by_libreoffice() {
    check_formats_layout("formats.xlsx", [210.0, 84.0, 140.0]);
}

#[test]
fn xls() {
    check_formats_layout("formats.xls", [210.0, 84.0, 140.0]);
}

#[test]
fn ods() {
    // LibreOffice turned the character widths into lengths with its own font metrics
    check_formats_layout("formats.ods", [222.0, 89.0, 148.0]);
}

#[test]
fn xlsx_widths_heights_and_hidden_lines() {
    let path = tmp("layout.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    for r in 0..6 {
        for c in 0..6 {
            ws.write_number(r, c, f64::from(r) * 10.0 + f64::from(c))
                .unwrap();
        }
    }
    ws.set_column_width_pixels(1, 150).unwrap();
    ws.set_column_range_width_pixels(3, 4, 40).unwrap();
    ws.set_column_hidden(5).unwrap();
    ws.set_row_height(2, 30).unwrap();
    ws.set_row_hidden(4).unwrap();
    wb.save(&path).unwrap();

    let mut wb = Workbook::open(&path, Locale::German).unwrap();
    let s = wb.load_sheet(0).unwrap();
    let l = s.layout();
    assert_eq!(l.cols, [(1, 1, 150.0), (3, 4, 40.0)]);
    assert_eq!(l.rows, [(2, 40.0)]);
}

#[test]
fn big_xlsx_has_its_widths_in_the_preview_and_all_heights_at_the_end() {
    let path = tmp("layout_big.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    for r in 0..PREVIEW_ROWS + 50 {
        ws.write_string(r, 0, "x").unwrap();
    }
    ws.set_column_width_pixels(0, 300).unwrap();
    ws.set_row_height(PREVIEW_ROWS + 20, 45).unwrap();
    wb.save(&path).unwrap();

    let mut wb = Workbook::open(&path, Locale::German).unwrap();
    let mut preview = None;
    let s = wb
        .load_sheet_with_preview(0, |p| preview = Some(p))
        .unwrap();
    let preview = preview.expect("the streamed path was taken");
    assert_eq!(preview.layout().col_width(0), Some(300.0));
    assert_eq!(s.layout().col_width(0), Some(300.0));
    assert_eq!(s.layout().rows, [(PREVIEW_ROWS + 20, 60.0)]);
}

#[test]
fn sizes_at_the_file_default_are_left_out() {
    let load = |file: &str| {
        let mut wb = Workbook::open(&fixture(file), Locale::German).unwrap();
        wb.load_sheet(0).unwrap().layout().clone()
    };
    assert!(load("demo.xlsx").rows.is_empty());
    // LibreOffice writes every column, the default ones as a range up to the last
    assert!(load("date.xls").cols.is_empty());
    assert!(load("date.xlsb").is_empty());
}

#[test]
fn xlsb_written_by_sheetjs() {
    let mut wb = Workbook::open(&fixture("layout.xlsb"), Locale::German).unwrap();
    let s = wb.load_sheet(0).unwrap();
    let l = s.layout();
    // SheetJS turned 210 and 84 pixels into characters of a 6-pixel digit
    assert_eq!(l.cols, [(0, 0, 245.0), (1, 1, 98.0)], "{l:?}");
    assert_eq!(l.rows, [(0, 40.0), (3, 32.0)], "{l:?}");
    assert_eq!(
        s.merged(0, 2),
        Some((
            ferrosheet_core::CellPos::new(0, 0),
            ferrosheet_core::CellPos::new(0, 2)
        ))
    );
}
