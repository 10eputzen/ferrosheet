//! What survives opening an `.xlsx`, editing one cell and saving it in place, and what
//! the warning before saving lists as lost.

use std::io::Read;
use std::path::{Path, PathBuf};

use std::collections::BTreeSet;

use ferrosheet_core::{EditSession, Lines, Locale, Loss, SheetFilter, Workbook, xlsx_filter};
use rust_xlsxwriter::{
    Chart, ChartType, Color, ConditionalFormatCell, ConditionalFormatCellRule, DataValidation,
    FilterCondition, FilterCriteria, Format, FormatBorder, Note, Sparkline, Table, Url,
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

/// What saving the file unchanged would lose.
fn losses(path: &Path) -> Vec<Loss> {
    EditSession::open_xlsx(path, Locale::Invariant)
        .unwrap()
        .losses(&[])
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
    s.save_xlsx(&path, &[]).unwrap();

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
        "<dataValidation type=\"list\" allowBlank=\"1\" showInputMessage=\"1\" showErrorMessage=\"1\" sqref=\"A8\"><formula1>\"a,b\"</formula1></dataValidation>",
        "<pageMargins ",
        "<legacyDrawing r:id=\"rIdKept2\"/>",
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

    for kept in ["<drawing r:id=", "<tableParts count=\"1\"><tablePart r:id="] {
        assert!(sheet.contains(kept), "{kept}");
    }

    // The filter condition is gone, which the warning before saving said.
    assert!(!sheet.contains("<autoFilter"));
    assert_eq!(losses(&path), []);
}

#[test]
fn the_parts_saving_drops_are_found_before_saving() {
    let path = tmp("roundtrip-losses.xlsx");
    rich(&path, true);
    assert_eq!(losses(&path), [Loss::Filter]);
    let plain = tmp("roundtrip-plain.xlsx");
    rich(&plain, false);
    assert_eq!(losses(&plain), []);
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
    assert_eq!(losses(&path), []);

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
    let sf = SheetFilter {
        filter: Some(&f),
        hidden: &hidden,
        shown: f.data_rows(),
    };
    s.save_xlsx(&path, &[Some(sf), None]).unwrap();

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
    s.save_xlsx(&path, &[]).unwrap();
    // the engine keeps the hidden row it read
    assert!(part(&path, "xl/worksheets/sheet1.xml").contains("hidden=\"1\""));
    let none = BTreeSet::new();
    let sf = SheetFilter {
        filter: None,
        hidden: &none,
        shown: range,
    };
    s.save_xlsx(&path, &[Some(sf), None]).unwrap();
    let xml = part(&path, "xl/worksheets/sheet1.xml");
    assert!(
        !xml.contains("hidden=\"1\"") && !xml.contains("<autoFilter"),
        "{xml}"
    );
    assert!(!part(&path, "xl/workbook.xml").contains("_FilterDatabase"));
    assert_eq!(xlsx_filter(&path, 0), None);
}

/// Two sheets with input rules that point to cells here, there and at lines that move.
fn with_rules(path: &Path) {
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("Form").unwrap();
    ws.write(0, 0, "Head").unwrap();
    let list = DataValidation::new().allow_list_formula("Lists!$A$2:$A$4".into());
    let list = list.set_input_title("Pick <one>").unwrap();
    ws.add_data_validation(1, 0, 9, 0, &list).unwrap();
    let rule = DataValidation::new().allow_custom("=B2>$D$1".into());
    ws.add_data_validation(1, 1, 9, 1, &rule).unwrap();
    ws.add_sparkline(1, 5, &Sparkline::new().set_range(("Lists", 1, 0, 3, 0)))
        .unwrap();
    ws.set_tab_color(Color::RGB(0x00B050));
    ws.set_landscape()
        .set_paper_size(9)
        .set_print_fit_to_pages(1, 0);
    ws.set_header("&CReport")
        .set_print_center_horizontally(true);
    ws.set_page_breaks(&[5]).unwrap();
    let ws = wb.add_worksheet();
    ws.set_name("Lists").unwrap();
    for r in 1..4 {
        ws.write(r, 0, r).unwrap();
    }
    wb.save(path).unwrap();
}

fn rules(path: &Path) -> Vec<(String, String)> {
    let xml = part(path, "xl/worksheets/sheet1.xml");
    let re = regex::Regex::new(
        r#"<dataValidation [^>]*sqref="([^"]*)"[^>]*><formula1>([^<]*)</formula1>"#,
    )
    .unwrap();
    re.captures_iter(&xml)
        .map(|c| (c[1].to_owned(), c[2].to_owned()))
        .collect()
}

fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
    want.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

#[test]
fn issue_6_rules_and_print_settings_survive_saving() {
    let path = tmp("keep-rules.xlsx");
    with_rules(&path);
    let before = part(&path, "xl/worksheets/sheet1.xml");
    let s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&path, &[]).unwrap();
    let after = part(&path, "xl/worksheets/sheet1.xml");
    let element = |xml: &str, name: &str| {
        let from = xml.find(&format!("<{name}")).expect(name);
        let end = xml[from..].find(&format!("</{name}>"));
        let len = end.unwrap_or_else(|| xml[from..].find("/>").unwrap());
        xml[from..from + len].to_owned()
    };
    for name in [
        "sheetPr",
        "dataValidations",
        "printOptions",
        "pageMargins",
        "pageSetup",
        "headerFooter",
        "rowBreaks",
        "x14:sparkline>",
    ] {
        let name = name.trim_end_matches('>');
        assert_eq!(element(&after, name), element(&before, name), "{name}");
    }
    // in the order the schema wants
    let at = |t: &str| after.find(t).unwrap();
    let order = [
        "<sheetPr",
        "<dimension",
        "<sheetData",
        "<dataValidations",
        "<printOptions",
        "<pageMargins",
        "<pageSetup",
        "<headerFooter",
        "<rowBreaks",
        "<extLst",
    ];
    assert!(order.is_sorted_by_key(|t| at(t)), "{after}");
    // the second sheet had none of it
    assert!(!part(&path, "xl/worksheets/sheet2.xml").contains("dataValidation"));
    // what was written can be read and saved again
    let s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.save_xlsx(&path, &[]).unwrap();
    assert_eq!(part(&path, "xl/worksheets/sheet1.xml"), after);
}

#[test]
fn issue_6_rules_follow_moved_lines_and_renamed_sheets() {
    let path = tmp("keep-rules-moved.xlsx");
    let out = tmp("keep-rules-moved-out.xlsx");
    with_rules(&path);
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.insert_lines(0, Lines::Rows, 0, 2).unwrap();
    s.insert_lines(1, Lines::Rows, 2, 1).unwrap();
    s.rename_sheet(1, "New list").unwrap();
    s.save_xlsx(&out, &[]).unwrap();
    assert_eq!(
        rules(&out),
        pairs(&[("A4:A12", "'New list'!$A$2:$A$5"), ("B4:B12", "B4&gt;$D$3"),])
    );
    let xml = part(&out, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains("<xm:f>'New list'!A2:A5</xm:f><xm:sqref>F4</xm:sqref>"),
        "{xml}"
    );
    assert!(xml.contains("<brk id=\"7\""), "{xml}");

    // Saving in between changes nothing: undo leads back to the file as it was.
    for _ in 0..3 {
        assert!(s.undo());
    }
    s.save_xlsx(&out, &[]).unwrap();
    let old = pairs(&[("A2:A10", "Lists!$A$2:$A$4"), ("B2:B10", "B2&gt;$D$1")]);
    assert_eq!(rules(&out), old);

    // Rules of deleted cells go without a warning, the others stay.
    s.delete_lines(0, Lines::Cols, 0, 1).unwrap();
    s.delete_lines(0, Lines::Rows, 1, 2).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    assert_eq!(rules(&out), pairs(&[("A2:A8", "A2&gt;$C$1")]));
}

#[test]
fn issue_6_rules_do_not_move_to_a_new_sheet_with_the_same_id() {
    let path = tmp("keep-rules-sheets.xlsx");
    let out = tmp("keep-rules-sheets-out.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    wb.add_worksheet().write(0, 0, 1).unwrap();
    let list = DataValidation::new().allow_list_strings(&["a"]).unwrap();
    let ws = wb.add_worksheet();
    ws.add_data_validation(0, 0, 0, 0, &list).unwrap();
    wb.save(&path).unwrap();
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    let ids = s.sheet_ids();
    s.delete_sheet(1).unwrap();
    s.add_sheet().unwrap();
    assert_eq!(s.sheet_ids(), ids);
    s.save_xlsx(&out, &[]).unwrap();
    assert!(!part(&out, "xl/worksheets/sheet2.xml").contains("dataValidation"));
    assert!(s.undo() && s.undo());
    s.save_xlsx(&out, &[]).unwrap();
    assert!(part(&out, "xl/worksheets/sheet2.xml").contains("<dataValidation "));
}

/// Cells and texts of the notes on the first sheet, read by another library.
fn notes(path: &Path) -> Vec<(String, String)> {
    let xml = part(path, "xl/comments1.xml");
    let re =
        regex::Regex::new(r#"(?s)<comment [^>]*ref="(\w+)".*?<t(?: [^>]*)?>(.*?)</t>"#).unwrap();
    re.captures_iter(&xml)
        .map(|c| (c[1].to_owned(), c[2].to_owned()))
        .collect()
}

/// The cells (row, column) the boxes of the notes belong to.
fn boxes(path: &Path) -> Vec<(String, String)> {
    let xml = part(path, "xl/drawings/vmlDrawing1.vml");
    let re = regex::Regex::new(r"<x:Row>(\d+)</x:Row>\s*<x:Column>(\d+)</x:Column>").unwrap();
    re.captures_iter(&xml)
        .map(|c| (c[1].to_owned(), c[2].to_owned()))
        .collect()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn issue_6_comments_survive_and_follow_their_cells() {
    let out = tmp("keep-comments.xlsx");
    let mut s = EditSession::open_xlsx(&fixture("comments.xlsx"), Locale::Invariant).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    let (two, five) = ("note two", "note five&#10;line");
    let unchanged = pairs(&[("A2", two), ("B5", five)]);
    assert_eq!(notes(&out), unchanged);
    assert_eq!(boxes(&out), pairs(&[("1", "0"), ("4", "1")]));
    let types = part(&out, "[Content_Types].xml");
    assert_eq!(types.matches("/xl/comments1.xml").count(), 1);
    assert_eq!(types.matches("/xl/drawings/vmlDrawing1.vml").count(), 1);

    // A1:B6 hold n1…n6 and 1…6: turned round, the notes go with their rows.
    let all = ferrosheet_core::Selection {
        anchor: ferrosheet_core::CellPos::new(0, 0),
        cursor: ferrosheet_core::CellPos::new(5, 1),
    };
    s.sort(0, &all, 1, true).unwrap();
    s.insert_lines(0, Lines::Cols, 1, 1).unwrap();
    s.save_xlsx(&out, &[]).unwrap();
    assert_eq!(notes(&out), pairs(&[("A5", two), ("C2", five)]));
    assert_eq!(boxes(&out), pairs(&[("4", "0"), ("1", "2")]));

    // The note of a deleted cell goes, and comes back with undo.
    s.delete_lines(0, Lines::Rows, 4, 1).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    assert_eq!(notes(&out), pairs(&[("C2", five)]));
    for _ in 0..3 {
        assert!(s.undo());
    }
    s.save_xlsx(&out, &[]).unwrap();
    assert_eq!(notes(&out), unchanged);

    // Without its last note the sheet needs no drawing either.
    s.delete_lines(0, Lines::Rows, 0, 5).unwrap();
    s.save_xlsx(&out, &[]).unwrap();
    assert!(!part(&out, "xl/worksheets/sheet1.xml").contains("legacyDrawing"));
    assert!(!part(&out, "[Content_Types].xml").contains("comments"));
    EditSession::open_xlsx(&out, Locale::Invariant).unwrap();
}

/// Copies the package `from` to `to` with the parts in `change` added or changed.
fn repack(from: &Path, to: &Path, change: &[(&str, &dyn Fn(String) -> String)]) {
    use std::io::Write;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(from).unwrap()).unwrap();
    let mut out = zip::ZipWriter::new(std::fs::File::create(to).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    let mut names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    let new = change.iter().map(|(n, _)| (*n).to_owned());
    let new: Vec<String> = new.filter(|n| !names.contains(n)).collect();
    names.extend(new);
    for name in names {
        let mut text = Vec::new();
        if let Ok(mut f) = zip.by_name(&name) {
            f.read_to_end(&mut text).unwrap();
        }
        if let Some((_, edit)) = change.iter().find(|(n, _)| *n == name) {
            text = edit(String::from_utf8(text).unwrap()).into_bytes();
        }
        out.start_file(name, options).unwrap();
        out.write_all(&text).unwrap();
    }
    out.finish().unwrap();
}

/// openpyxl names the part with the notes by its full path.
#[test]
fn files_that_name_their_notes_by_full_path_can_be_edited() {
    let path = tmp("full-path.xlsx");
    let rels = "xl/worksheets/_rels/sheet1.xml.rels";
    repack(
        &fixture("comments.xlsx"),
        &path,
        &[(rels, &|t| t.replace("\"../", "\"/xl/"))],
    );
    assert!(part(&path, rels).contains("\"/xl/comments1.xml\""));
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.set_input(0, 0, 0, "edited").unwrap();
    s.save_xlsx(&path, &[]).unwrap();
    assert_eq!(notes(&path).len(), 2);
}

#[test]
fn issue_6_threaded_comments_keep_their_people() {
    let path = tmp("keep-threads.xlsx");
    let out = tmp("keep-threads-out.xlsx");
    const REL: &str = "http://schemas.microsoft.com/office/2017/10/relationships";
    let add =
        |end: &'static str, new: String| move |s: String| s.replace(end, &(new.clone() + end));
    let rel = |id: &str, kind: &str, target: &str| {
        format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{target}"/>"#)
    };
    let thread = r#"<ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><threadedComment ref="B5" dT="2026-01-01T00:00:00.00" personId="{1}" id="{2}"><text>why?</text></threadedComment></ThreadedComments>"#;
    let persons = r#"<personList xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><person displayName="Ann" id="{1}" userId="ann" providerId="None"/></personList>"#;
    repack(
        &fixture("comments.xlsx"),
        &path,
        &[
            (
                "xl/worksheets/_rels/sheet1.xml.rels",
                &add(
                    "</Relationships>",
                    rel(
                        "rId9",
                        "threadedComment",
                        "../threadedComments/threadedComment1.xml",
                    ),
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                &add(
                    "</Relationships>",
                    rel("rId99", "person", "persons/person.xml"),
                ),
            ),
            ("xl/threadedComments/threadedComment1.xml", &|_| {
                thread.into()
            }),
            ("xl/persons/person.xml", &|_| persons.into()),
        ],
    );
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.insert_lines(0, Lines::Rows, 0, 1).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    let saved = part(&out, "xl/threadedComments/threadedComment1.xml");
    assert!(saved.contains(r#"<threadedComment ref="B6""#), "{saved}");
    assert_eq!(part(&out, "xl/persons/person.xml"), persons);
    let rels = part(&out, "xl/_rels/workbook.xml.rels");
    assert!(rels.contains(&format!(
        r#"Type="{REL}/person" Target="persons/person.xml""#
    )));
    let rels = part(&out, "xl/worksheets/_rels/sheet1.xml.rels");
    assert!(rels.contains(&format!("{REL}/threadedComment")), "{rels}");
}

/// The names of the parts in a package.
fn part_names(path: &Path) -> Vec<String> {
    let zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    zip.file_names().map(|n| n.unwrap().into_owned()).collect()
}

#[test]
fn issue_6_charts_and_pivot_tables_follow_their_data() {
    let out = tmp("keep-pivot.xlsx");
    let mut s = EditSession::open_xlsx(&fixture("pivot.xlsx"), Locale::Invariant).unwrap();
    s.save_xlsx(&out, &[]).unwrap();
    let (chart, cache) = (
        "xl/charts/chart1.xml",
        "xl/pivotCache/pivotCacheDefinition1.xml",
    );
    for same in [chart, cache, "xl/pivotTables/pivotTable1.xml"] {
        assert_eq!(part(&out, same), part(&fixture("pivot.xlsx"), same));
    }

    s.insert_lines(0, Lines::Rows, 2, 1).unwrap();
    s.rename_sheet(0, "My sales").unwrap();
    s.insert_lines(1, Lines::Rows, 0, 1).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    let text = part(&out, chart);
    assert!(text.contains("<c:f>'My sales'!$C$2:$C$7</c:f>"), "{text}");
    let text = part(&out, cache);
    assert!(text.contains(r#"ref="A1:C7" sheet="My sales""#), "{text}");
    let text = part(&out, "xl/pivotTables/pivotTable1.xml");
    assert!(text.contains(r#"<location ref="A6:B10""#), "{text}");
    let book = part(&out, "xl/workbook.xml");
    assert!(
        book.contains(r#"<pivotCaches><pivotCache r:id="rIdKept1" cacheId="1"/></pivotCaches>"#),
        "{book}"
    );
    let types = part(&out, "[Content_Types].xml");
    for name in part_names(&out).iter().filter(|n| n.contains("ivot")) {
        assert!(name.ends_with(".rels") || types.contains(name), "{name}");
    }
    let again = EditSession::open_xlsx(&out, Locale::Invariant).unwrap();
    assert_eq!(again.losses(&[]), []);

    // A line inside the pivot table: Excel does not allow that.
    s.insert_lines(1, Lines::Rows, 7, 1).unwrap();
    assert_eq!(s.losses(&[]), [Loss::PivotTables]);
    s.save_xlsx(&out, &[]).unwrap();
    assert!(!part_names(&out).iter().any(|n| n.contains("ivot")));
    assert!(!part(&out, "xl/workbook.xml").contains("pivotCache"));
    // Without its sheet there is nothing to lose.
    s.delete_sheet(1).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    EditSession::open_xlsx(&out, Locale::Invariant).unwrap();
}

/// Column names of the first table in a saved file.
fn column_names(path: &Path) -> Vec<String> {
    let table = part(path, "xl/tables/table1.xml");
    let names = table.split("<tableColumn ").skip(1);
    let name = |t: &str| {
        t.split("name=\"")
            .nth(1)?
            .split('"')
            .next()
            .map(str::to_owned)
    };
    names.filter_map(name).collect()
}

#[test]
fn issue_6_tables_match_their_cells() {
    let path = tmp("keep-table.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    for (c, name) in ["Item", "Price"].into_iter().enumerate() {
        ws.write(1, c as u16, name).unwrap();
        ws.write(2, c as u16, 1).unwrap();
        ws.write(3, c as u16, 2).unwrap();
    }
    ws.add_table(1, 0, 3, 1, &Table::new()).unwrap();
    wb.save(&path).unwrap();
    let names = column_names(&path);

    let out = tmp("keep-table-out.xlsx");
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    assert_eq!(
        part(&out, "xl/tables/table1.xml"),
        part(&path, "xl/tables/table1.xml")
    );

    s.set_input(0, 1, 0, "New name").unwrap();
    s.insert_lines(0, Lines::Rows, 0, 2).unwrap();
    s.insert_lines(0, Lines::Rows, 5, 1).unwrap();
    s.save_xlsx(&out, &[]).unwrap();
    assert_eq!(column_names(&out), ["New name", names[1].as_str()]);
    let table = part(&out, "xl/tables/table1.xml");
    assert_eq!(table.matches(r#"ref="A4:B7""#).count(), 2, "{table}");

    // Filter buttons of the sheet inside the table, which Excel does not allow.
    let filter = ferrosheet_core::AutoFilter::new(ferrosheet_core::Selection {
        anchor: ferrosheet_core::CellPos::new(3, 0),
        cursor: ferrosheet_core::CellPos::new(6, 1),
    });
    let hidden = BTreeSet::new();
    let filters = [Some(SheetFilter {
        filter: Some(&filter),
        hidden: &hidden,
        shown: None,
    })];
    assert_eq!(s.losses(&filters), [Loss::Tables]);
    s.save_xlsx(&out, &filters).unwrap();
    assert!(!part(&out, "xl/worksheets/sheet1.xml").contains("tablePart"));

    // A header that is no text.
    s.set_input(0, 3, 1, "12").unwrap();
    assert_eq!(s.losses(&[]), [Loss::Tables]);
    assert!(s.undo());
    assert_eq!(s.losses(&[]), []);
}

#[test]
fn issue_6_pictures_and_the_sheet_background_stay() {
    // the smallest PNG there is
    let png = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 100, 248, 207, 80,
        15, 0, 3, 134, 1, 128, 90, 52, 125, 107, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let image = rust_xlsxwriter::Image::new_from_buffer(&png).unwrap();
    let path = tmp("keep-pictures.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.write(0, 0, 1).unwrap();
    ws.insert_image(4, 1, &image).unwrap();
    ws.insert_background_image(&image);
    ws.set_header("&L&G");
    ws.set_header_image(&image, rust_xlsxwriter::HeaderImagePosition::Left)
        .unwrap();
    wb.save(&path).unwrap();

    let out = tmp("keep-pictures-out.xlsx");
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.insert_lines(0, Lines::Rows, 0, 3).unwrap();
    assert_eq!(s.losses(&[]), []);
    s.save_xlsx(&out, &[]).unwrap();
    let sheet = part(&out, "xl/worksheets/sheet1.xml");
    for element in ["<drawing ", "<legacyDrawingHF ", "<picture "] {
        assert!(sheet.contains(element), "{element}");
    }
    assert!(part(&out, "xl/drawings/drawing1.xml").contains("<xdr:row>7</xdr:row>"));
    let media = |p: &Path| {
        let names = part_names(p);
        names.iter().filter(|n| n.contains("media")).count()
    };
    assert_eq!(media(&out), media(&path));
}

/// For each cell of a sheet part its `(locked, hidden)`, as the cell formats have it.
fn cell_protection(path: &Path, sheet: &str) -> std::collections::BTreeMap<String, (bool, bool)> {
    let styles = part(path, "xl/styles.xml");
    let from = styles.find("<cellXfs").unwrap();
    let xfs = &styles[from..styles.find("</cellXfs>").unwrap()];
    let xfs: Vec<(bool, bool)> = xfs
        .split("<xf ")
        .skip(1)
        .map(|xf| {
            let has = |name: &str, values: [&str; 2]| {
                let find = |v: &str| xf.contains(&format!("{name}=\"{v}\""));
                values.into_iter().any(find)
            };
            (!has("locked", ["0", "false"]), has("hidden", ["1", "true"]))
        })
        .collect();
    let cell = regex::Regex::new(r#"<c r="([A-Z]+[0-9]+)"([^>]*)>"#).unwrap();
    let style = regex::Regex::new(r#"\bs="([0-9]+)""#).unwrap();
    cell.captures_iter(&part(path, sheet))
        .map(|c| {
            // without a number it is the first format
            let xf = style.captures(&c[2]).map_or(0, |s| s[1].parse().unwrap());
            (c[1].to_owned(), xfs[xf])
        })
        .collect()
}

#[test]
fn issue_88_protection_and_grid_lines_survive_saving() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/protected.xlsx");
    let path = tmp("protected.xlsx");
    // LibreOffice leaves out what is locked
    let lock = |t: String| {
        let new = "<workbookProtection lockStructure=\"1\"/>";
        t.replace("<workbookProtection/>", new)
    };
    repack(&fixture, &path, &[("xl/workbook.xml", &lock)]);
    let first = "xl/worksheets/sheet1.xml";
    let before = cell_protection(&path, first);
    assert_eq!(before["A1"], (true, false));
    assert_eq!(before["A2"], (false, false));
    assert_eq!(before["B2"], (true, true));

    let out = tmp("keep-protection.xlsx");
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    assert_eq!(s.losses(&[]), []);
    // A restyled input cell stays one, and so does one that moves.
    let a2 = ferrosheet_core::Selection::single(ferrosheet_core::CellPos::new(1, 0));
    s.set_style(0, &a2, ferrosheet_core::StyleChange::Bold(true))
        .unwrap();
    s.insert_lines(0, Lines::Rows, 1, 1).unwrap();
    s.save_xlsx(&out, &[]).unwrap();

    let after = cell_protection(&out, first);
    assert_eq!(after["A1"], (true, false));
    assert_eq!(after["A3"], (false, false));
    assert_eq!(after["A4"], (false, false));
    assert_eq!(after["B3"], (true, true));
    let sheet = part(&out, first);
    assert!(sheet.contains("<sheetProtection "), "{sheet}");
    assert!(sheet.find("<sheetProtection ") > sheet.find("</sheetData>"));
    assert!(!part(&out, "xl/worksheets/sheet2.xml").contains("<sheetProtection"));
    let book = part(&out, "xl/workbook.xml");
    let lock = "<workbookProtection lockStructure=\"1\"/><bookViews>";
    assert!(book.contains(lock), "{book}");
    for sheet in [first, "xl/worksheets/sheet2.xml"] {
        assert!(
            !part(&out, sheet).contains("showGridLines=\"0\""),
            "{sheet}"
        );
    }

    // Saving again and again does not pile up fonts.
    let fonts = |p: &Path| part(p, "xl/styles.xml").matches("<font>").count();
    let again = tmp("keep-protection-again.xlsx");
    let s = EditSession::open_xlsx(&out, Locale::Invariant).unwrap();
    s.save_xlsx(&again, &[]).unwrap();
    assert_eq!(fonts(&again), fonts(&out));
    assert_eq!(cell_protection(&again, first), after);
    assert!(!part(&again, "xl/styles.xml").contains("<family val=\"1"));
}

#[test]
fn issue_88_ranges_with_their_own_password_move_with_their_cells() {
    let path = tmp("keep-ranges.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.write(4, 0, 1).unwrap();
    ws.protect();
    ws.unprotect_range(1, 0, 3, 0).unwrap();
    wb.save(&path).unwrap();
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.insert_lines(0, Lines::Rows, 0, 2).unwrap();
    s.save_xlsx(&path, &[]).unwrap();
    let sheet = part(&path, "xl/worksheets/sheet1.xml");
    assert!(
        sheet.contains(r#"<protectedRange sqref="A4:A6""#),
        "{sheet}"
    );
    s.delete_lines(0, Lines::Rows, 2, 5).unwrap();
    s.save_xlsx(&path, &[]).unwrap();
    let sheet = part(&path, "xl/worksheets/sheet1.xml");
    assert!(!sheet.contains("protectedRange"), "{sheet}");
    assert!(sheet.contains("<sheetProtection "), "{sheet}");
}
