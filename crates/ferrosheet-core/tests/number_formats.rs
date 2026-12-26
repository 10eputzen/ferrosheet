//! The number formats stored in a file show when it is opened (issue 103).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ferrosheet_core::{CellPos, EditSession, Locale, Query, Sheet, Workbook, find_all};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn load(path: &Path, locale: Locale) -> Sheet {
    let mut wb = Workbook::open(path, locale).unwrap();
    wb.load_sheet(0).unwrap()
}

fn column(sheet: &Sheet) -> Vec<String> {
    (0..sheet.rows)
        .map(|r| sheet.display(r, 0).into_owned())
        .collect()
}

const SHOWN: [&str; 16] = [
    "1,811.54 €",
    "-0.01 €",
    "25%",
    "-12.3%",
    "0.50",
    "1,234,567",
    "00042",
    "1.23E+04",
    "-3.00",
    "(3)",
    "none",
    "1.5k",
    "15",
    "-1,811.54 €",
    "1811.54",
    // fractions are not supported and show the plain number
    "0.5",
];

#[test]
fn issue_103_number_formats_of_all_file_types_show() {
    for name in ["numbers.xlsx", "numbers.xls", "numbers.ods"] {
        // some programs put the minus sign apart from the number to fill the cell
        let shown = column(&load(&fixture(name), Locale::Invariant));
        let shown: Vec<_> = shown.iter().map(|s| s.replace("- ", "-")).collect();
        assert_eq!(shown, SHOWN, "{name}");
    }
    let german = load(&fixture("numbers.xlsx"), Locale::German);
    assert_eq!(german.display(0, 0), "1.811,54 €");
    assert_eq!(german.plain(0, 0), "1811,54");
}

#[test]
fn issue_103_editing_a_cell_does_not_change_how_the_others_look() {
    let path = fixture("numbers.xlsx");
    let mut s = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    s.insert_lines(0, ferrosheet_core::Lines::Rows, 20, 1)
        .unwrap();
    assert_eq!(column(&s.snapshot(0).0)[..16], SHOWN);
}

#[test]
fn issue_103_search_finds_numbers_as_shown_and_as_typed() {
    let sheet = load(&fixture("numbers.xlsx"), Locale::Invariant);
    let first = CellPos::new(0, 0);
    for q in ["1,811.54 €", "1811.54"] {
        assert!(find_all(&sheet, &Query::text(q)).contains(&first), "{q}");
        let exact = Query::text_case(q, true);
        assert!(find_all(&sheet, &exact).contains(&first), "{q}");
    }
    let whole = Query::regex(r"^0\.25$").unwrap();
    assert_eq!(find_all(&sheet, &whole), [CellPos::new(2, 0)]);
}

#[test]
fn issue_103_filters_stored_with_plain_values_still_match() {
    use rust_xlsxwriter::{FilterCondition, Format};
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for (name, value) in [("shown", "25%"), ("plain", "0.25")] {
        let path = dir.join(format!("number-filter-{name}.xlsx"));
        let mut wb = rust_xlsxwriter::Workbook::new();
        let ws = wb.add_worksheet();
        let percent = Format::new().set_num_format("0%");
        ws.write(0, 0, "Rate").unwrap();
        ws.write_with_format(1, 0, 0.25, &percent).unwrap();
        ws.write_with_format(2, 0, 0.5, &percent).unwrap();
        ws.autofilter(0, 0, 2, 0).unwrap();
        let keep = FilterCondition::new().add_list_filter(value);
        ws.filter_column(0, &keep).unwrap();
        wb.save(&path).unwrap();
        let sheet = load(&path, Locale::Invariant);
        let filter = sheet.file_filter().unwrap();
        assert_eq!(filter.hidden_rows(&sheet), BTreeSet::from([2]), "{name}");
    }
}
