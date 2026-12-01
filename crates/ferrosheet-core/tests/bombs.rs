//! Files of a few kilobytes that claim gigabytes must end in an error before the
//! parser reserves the memory. A failed allocation would end the program.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use ferrosheet_core::{LoadError, Locale, Workbook};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(path).unwrap()
}

fn write_file(bytes: &[u8], name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bombs");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Opening the file and loading every sheet must fail with `TooLarge` or as damaged.
fn assert_rejected(bytes: &[u8], name: &str, too_large: bool) {
    let path = write_file(bytes, name);
    let err = match Workbook::open(&path, Locale::German) {
        Err(e) => e,
        Ok(mut wb) => (0..wb.sheet_names.len())
            .find_map(|i| wb.load_sheet(i).err())
            .unwrap_or_else(|| panic!("{name} was opened")),
    };
    match (too_large, &err) {
        (true, LoadError::TooLarge(_)) | (false, LoadError::Format(_)) => {}
        _ => panic!("{name}: unexpected error {err:?}"),
    }
}

/// Copies a zip archive, replacing (or adding) one entry.
fn with_entry(archive: &[u8], name: &str, content: &[u8]) -> Vec<u8> {
    let mut src = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut replaced = false;
    for i in 0..src.len() {
        let mut entry = src.by_index(i).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        out.start_file(&entry_name, opts).unwrap();
        if entry_name == name {
            out.write_all(content).unwrap();
            replaced = true;
        } else {
            out.write_all(&data).unwrap();
        }
    }
    if !replaced {
        out.start_file(name, opts).unwrap();
        out.write_all(content).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// More shared strings than cells a sheet may have: a declared count alone makes the
/// parser reserve memory for it. (Counting the strings themselves is tested in
/// excel-rs-core; a file with that many takes too long to build here.)
#[test]
fn xlsx_declared_shared_strings() {
    let xml = r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" uniqueCount="4000000000"><si><t>a</t></si></sst>"#;
    let bytes = with_entry(
        &fixture("demo.xlsx"),
        "xl/sharedStrings.xml",
        xml.as_bytes(),
    );
    assert_rejected(&bytes, "declared.xlsx", true);
}

/// A record that claims 256 MB in a part of eight bytes.
#[test]
fn xlsb_record_longer_than_its_part() {
    let record = [0x01, 0xFF, 0xFF, 0xFF, 0x7F, 0, 0, 0];
    let bytes = with_entry(&fixture("date.xlsb"), "xl/worksheets/sheet1.bin", &record);
    assert_rejected(&bytes, "record.xlsb", false);
}

/// One row with a value in every column, repeated a million times.
#[test]
fn ods_repeated_rows_and_columns() {
    let xml = r#"<?xml version="1.0"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet>
<table:table table:name="Daten"><table:table-row table:number-rows-repeated="1000000"><table:table-cell table:number-columns-repeated="16384" office:value-type="float" office:value="1"><text:p>1</text:p></table:table-cell></table:table-row></table:table>
</office:spreadsheet></office:body></office:document-content>"#;
    let bytes = with_entry(&fixture("date.ods"), "content.xml", xml.as_bytes());
    assert_rejected(&bytes, "repeated.ods", true);
}

/// Minimal BIFF8 workbook: `sheets` BoundSheet8 entries that all point at one
/// worksheet with the given records.
fn xls(sheets: usize, worksheet: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let record = |out: &mut Vec<u8>, typ: u16, data: &[u8]| {
        out.extend_from_slice(&typ.to_le_bytes());
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(data);
    };
    let bof = [0x00, 0x06, 0x05, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let bound_sheet = |offset: u32| {
        let mut d = offset.to_le_bytes().to_vec();
        d.extend_from_slice(&[0, 0, 1, 0, b'S']);
        d
    };
    let globals_len = 4 + bof.len() + sheets * (4 + bound_sheet(0).len()) + 4;
    let mut stream = Vec::new();
    record(&mut stream, 0x0809, &bof);
    for _ in 0..sheets {
        record(&mut stream, 0x0085, &bound_sheet(globals_len as u32));
    }
    record(&mut stream, 0x000A, &[]);
    let mut sheet_bof = bof;
    sheet_bof[2] = 0x10;
    record(&mut stream, 0x0809, &sheet_bof);
    for (typ, data) in worksheet {
        record(&mut stream, *typ, data);
    }
    record(&mut stream, 0x000A, &[]);
    let mut cfb = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    cfb.create_stream("/Workbook")
        .unwrap()
        .write_all(&stream)
        .unwrap();
    cfb.into_inner().into_inner()
}

fn number(row: u16, col: u16) -> (u16, Vec<u8>) {
    let mut d = row.to_le_bytes().to_vec();
    d.extend_from_slice(&col.to_le_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(&1.0f64.to_le_bytes());
    (0x0203, d)
}

/// 65,536 × 256 cells from two records, listed as 100 sheets: the parser builds
/// every sheet as a dense grid when the file is opened.
#[test]
fn xls_far_away_cell_in_many_sheets() {
    let bytes = xls(100, &[number(0, 0), number(0xFFFF, 0xFF)]);
    assert_rejected(&bytes, "far.xls", true);
}

/// A Dimensions record claiming 1,000,000 × 255 cells, which the parser reserves.
#[test]
fn xls_dimensions_record() {
    let mut d = 0u32.to_le_bytes().to_vec();
    d.extend_from_slice(&1_000_000u32.to_le_bytes());
    d.extend_from_slice(&0u16.to_le_bytes());
    d.extend_from_slice(&255u16.to_le_bytes());
    d.extend_from_slice(&[0, 0]);
    let bytes = xls(1, &[(0x0200, d)]);
    assert_rejected(&bytes, "dimensions.xls", true);
}

/// The same files within the limits still open.
#[test]
fn small_files_open() {
    let bytes = xls(2, &[number(0, 0), number(9, 3)]);
    let path = write_file(&bytes, "small.xls");
    let mut wb = Workbook::open(&path, Locale::German).unwrap();
    let sheet = wb.load_sheet(0).unwrap();
    assert_eq!((sheet.rows, sheet.cols), (10, 4));
}

/// Two cells, A1 and XFD1048576: as a dense grid that is 17 billion cells.
#[test]
fn xlsx_far_away_cell() {
    let xml = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576"><v>2</v></c></row></sheetData></worksheet>"#;
    let bytes = with_entry(
        &fixture("demo.xlsx"),
        "xl/worksheets/sheet1.xml",
        xml.as_bytes(),
    );
    assert_rejected(&bytes, "far.xlsx", true);
}

/// A formatted empty cell far away is no reason to refuse a file: it does not
/// widen the sheet.
#[test]
fn xlsx_formatted_empty_cell_far_away_opens() {
    let xml = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:B2"/><sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1" s="1"/></row><row r="2"><c r="B2"><v>2</v></c></row><row r="1048576"><c r="XFD1048576" s="1"/></row></sheetData></worksheet>"#;
    let bytes = with_entry(
        &fixture("demo.xlsx"),
        "xl/worksheets/sheet1.xml",
        xml.as_bytes(),
    );
    let path = write_file(&bytes, "formatted.xlsx");
    let mut wb = Workbook::open(&path, Locale::German).unwrap();
    let sheet = wb.load_sheet(0).unwrap();
    assert_eq!((sheet.rows, sheet.cols), (2, 2));
}

/// A declared size alone does not allocate: the sheet is as big as its cells.
#[test]
fn xlsx_huge_declared_size() {
    let xml = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:XFD1048576"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#;
    let bytes = with_entry(
        &fixture("demo.xlsx"),
        "xl/worksheets/sheet1.xml",
        xml.as_bytes(),
    );
    let path = write_file(&bytes, "declared.xlsx");
    let mut wb = Workbook::open(&path, Locale::German).unwrap();
    let sheet = wb.load_sheet(0).unwrap();
    assert_eq!((sheet.rows, sheet.cols), (1, 1));
}
