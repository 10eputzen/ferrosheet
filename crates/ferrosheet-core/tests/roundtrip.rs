//! What survives opening an `.xlsx`, editing one cell and saving it in place, and what
//! the warning before saving lists as lost.

use std::io::Read;
use std::path::{Path, PathBuf};

use std::collections::BTreeSet;

use ferrosheet_core::{
    EditSession, Locale, Loss, SheetFilter, Workbook, save_losses, write_filters, xlsx_filter,
};
use rust_xlsxwriter::{
    Chart, ChartType, Color, ConditionalFormatCell, ConditionalFormatCellRule, DataValidation,
    FilterCondition, FilterCriteria, Format, FormatBorder, Note, Table, Url,
};

fn tmp(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(dir).unwrap();
    dir.join(name)
}

/// One part of a saved file as text.
fn part(path: &Path, name: &str) -> String {
    let file = std::fs::File::open(path).unwrap();
    let mut zip = zip::ZipArchive::new(file).unwrap();
    let mut s = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

/// A workbook with the formatting people use, plus the parts saving drops.
fn rich(path: &Path, lossy: bool) {
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("Data").unwrap();
    let bold = Format::new()
        .set_bold()
        .set_font_color(Color::RGB(0xC00000));
    let fill = Format::new().set_background_color(Color::RGB(0xFFC000));
    let border = Format::new().set_border(FormatBorder::Thin);
    let money = Format::new().set_num_format("#,##0.00 \"€\"");
    ws.write_with_format(0, 0, "Head", &bold).unwrap();
    ws.write_with_format(1, 0, "Fill", &fill).unwrap();
    ws.write_with_format(2, 0, "Border", &border).unwrap();
    ws.write_number_with_format(3, 0, 1234.5, &money).unwrap();
    ws.merge_range(5, 0, 5, 2, "Merged", &Format::new())
        .unwrap();
    ws.set_column_width(0, 30).unwrap();
    ws.set_row_height(6, 40).unwrap();
    ws.set_freeze_panes(1, 1).unwrap();
    ws.write_url(8, 0, Url::new("https://example.com")).unwrap();
    ws.write(15, 0, 1).unwrap();
    let cf = ConditionalFormatCell::new()
        .set_rule(ConditionalFormatCellRule::GreaterThan(0))
        .set_format(Format::new().set_bold());
    ws.add_conditional_format(15, 0, 15, 0, &cf).unwrap();
    if lossy {
        ws.insert_note(0, 1, &Note::new("a note")).unwrap();
        let dv = DataValidation::new()
            .allow_list_strings(&["a", "b"])
            .unwrap();
        ws.add_data_validation(7, 0, 7, 0, &dv).unwrap();
        ws.autofilter(10, 0, 12, 1).unwrap();
        // A condition, which ferrosheet's value lists cannot keep.
        let gt = FilterCondition::new().add_custom_filter(FilterCriteria::GreaterThan, 5);
        ws.filter_column(1, &gt).unwrap();
        ws.add_table(20, 0, 22, 1, &Table::new()).unwrap();
        let mut chart = Chart::new(ChartType::Column);
        chart.add_series().set_values("Data!$A$16:$A$16");
        ws.insert_chart(2, 4, &chart).unwrap();
    }
    wb.define_name("Amount", "=Data!$A$4").unwrap();
    wb.save(path).unwrap();
}

#[test]
fn saving_in_place_keeps_cell_formatting_and_layout() {
    let path = tmp("roundtrip-keep.xlsx");
    rich(&path, true);
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.set_input(0, 30, 0, "edited").unwrap();
    s.save_xlsx(&path).unwrap();

    let sheet = part(&path, "xl/worksheets/sheet1.xml");
    let styles = part(&path, "xl/styles.xml");
    let book = part(&path, "xl/workbook.xml");
    for kept in [
        "<mergeCell ref=\"A6:C6\"/>",
        "width=\"30.7109375\" customWidth=\"1\"",
        "ht=\"39.75\" customHeight=\"1\"",
        "xSplit=\"1\" ySplit=\"1\"",
        "<hyperlink ref=\"A9\"",
        "<conditionalFormatting sqref=\"A16\">",
    ] {
        assert!(sheet.contains(kept), "{kept}");
    }
    for kept in [
        "formatCode=\"#,##0.00 &quot;€&quot;\"",
        "<b/>",
        "rgb=\"FFC00000\"",
        "rgb=\"FFFFC000\"",
        "style=\"thin\"",
    ] {
        assert!(styles.contains(kept), "{kept}");
    }
    assert!(book.contains("<definedName name=\"Amount\">Data!$A$4</definedName>"));

    // The rest is gone, which the warning before saving said.
    for lost in [
        "<dataValidation",
        "<autoFilter",
        "<tablePart",
        "<drawing",
        "<legacyDrawing",
    ] {
        assert!(!sheet.contains(lost), "{lost}");
    }
    assert!(save_losses(&path).is_empty());
}

#[test]
fn the_parts_saving_drops_are_found_before_saving() {
    let path = tmp("roundtrip-losses.xlsx");
    rich(&path, true);
    assert_eq!(
        save_losses(&path),
        [
            Loss::Comments,
            Loss::Validation,
            Loss::Filter,
            Loss::Tables,
            Loss::Drawings
        ]
    );
    let plain = tmp("roundtrip-plain.xlsx");
    rich(&plain, false);
    assert!(save_losses(&plain).is_empty());
    assert!(save_losses(&tmp("does-not-exist.xlsx")).is_empty());
}

/// A list with an AutoFilter on its first column that keeps "East" and empty cells.
fn filtered(path: &Path) {
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("List").unwrap();
    for (r, (region, n)) in [
        ("Region", 0),
        ("East", 1),
        ("West & Co", 2),
        ("East", 3),
        ("", 4),
    ]
    .into_iter()
    .enumerate()
    {
        if !region.is_empty() {
            ws.write(r as u32, 0, region).unwrap();
        }
        if r > 0 {
            ws.write(r as u32, 1, n).unwrap();
        }
    }
    ws.autofilter(0, 0, 4, 1).unwrap();
    let keep = FilterCondition::new()
        .add_list_filter("East")
        .add_list_blanks_filter();
    ws.filter_column(0, &keep).unwrap();
    ws.set_row_hidden(2).unwrap();
    wb.add_worksheet().set_name("Other").unwrap();
    wb.save(path).unwrap();
}

#[test]
fn autofilter_is_read_and_written_back() {
    let path = tmp("roundtrip-filter.xlsx");
    filtered(&path);
    // value lists are no loss any more
    assert!(save_losses(&path).is_empty());

    let mut wb = Workbook::open(&path, Locale::Invariant).unwrap();
    let sheet = wb.load_sheet(0).unwrap();
    let f = sheet.file_filter().expect("filter read").clone();
    assert_eq!(f.area.bounds().1.row, 4);
    let allowed: BTreeSet<String> = ["", "East"].map(String::from).into();
    assert_eq!(f.columns.len(), 1);
    assert_eq!(f.columns[&0], allowed);
    let hidden = f.hidden_rows(&sheet);
    assert_eq!(hidden, [2].into());
    assert_eq!(xlsx_filter(&path, 0), Some(f.clone()));
    assert_eq!(xlsx_filter(&path, 1), None);

    // Edit and save in place: the engine drops the filter, ferrosheet adds it again.
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.set_input(0, 1, 1, "10").unwrap();
    s.save_xlsx(&path).unwrap();
    let sf = SheetFilter {
        filter: Some(&f),
        hidden: &hidden,
        shown: f.data_rows(),
    };
    write_filters(&path, &s.sheet_names(), &[Some(sf), None]).unwrap();

    let xml = part(&path, "xl/worksheets/sheet1.xml");
    assert!(xml.contains(r#"<autoFilter ref="A1:B5">"#), "{xml}");
    assert!(xml.contains(r#"<filters blank="1"><filter val="East"/></filters>"#));
    let row3 = xml.find(r#"<row r="3""#).unwrap();
    assert!(
        xml[row3..]
            .split('>')
            .next()
            .unwrap()
            .contains(r#"hidden="1""#)
    );
    let book = part(&path, "xl/workbook.xml");
    assert!(book.contains(
        r#"<definedName name="_xlnm._FilterDatabase" localSheetId="0" hidden="1">&apos;List&apos;!$A$1:$B$5</definedName>"#
    ), "{book}");

    let mut wb = Workbook::open(&path, Locale::Invariant).unwrap();
    let sheet = wb.load_sheet(0).unwrap();
    assert_eq!(sheet.file_filter(), Some(&f));
    assert_eq!(sheet.display(1, 1), "10");
    assert_eq!(wb.load_sheet(1).unwrap().file_filter(), None);
    // and the engine can open what was written
    EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
}

#[test]
fn turning_the_filter_off_shows_its_rows_again() {
    let path = tmp("roundtrip-filter-off.xlsx");
    filtered(&path);
    let range = xlsx_filter(&path, 0).unwrap().data_rows();
    let s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.save_xlsx(&path).unwrap();
    // the engine keeps the hidden row it read
    assert!(part(&path, "xl/worksheets/sheet1.xml").contains("hidden=\"1\""));
    let none = BTreeSet::new();
    let sf = SheetFilter {
        filter: None,
        hidden: &none,
        shown: range,
    };
    write_filters(&path, &s.sheet_names(), &[Some(sf), None]).unwrap();
    let xml = part(&path, "xl/worksheets/sheet1.xml");
    assert!(
        !xml.contains("hidden=\"1\"") && !xml.contains("<autoFilter"),
        "{xml}"
    );
    assert!(!part(&path, "xl/workbook.xml").contains("_FilterDatabase"));
    assert_eq!(xlsx_filter(&path, 0), None);
}
