//! Cell formats read from `.xlsx` files: fonts, fills, alignment and merged cells.

use std::path::{Path, PathBuf};

use ferrosheet_core::{CellPos, CellStyle, HAlign, Locale, PREVIEW_ROWS, Workbook};
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatPattern};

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

#[test]
fn the_styles_fixture_shows_its_fonts_fills_and_merged_title() {
    let mut wb = Workbook::open(&fixture("styles.xlsx"), Locale::German).unwrap();
    let s = wb.load_sheet(0).unwrap();

    // title: bold 14 pt, A1:B1 merged
    let title = s.style(0, 0);
    assert!(title.bold);
    assert_eq!(title.size, Some(140));
    assert_eq!(title.fill, None);
    assert_eq!(
        s.merged(0, 1),
        Some((CellPos::new(0, 0), CellPos::new(0, 1)))
    );
    assert_eq!(s.merged(2, 0), None);

    // header: white bold text on teal
    for c in 0..2 {
        let h = s.style(2, c);
        assert!(h.bold, "header {c}");
        assert_eq!(h.fill, Some([0x00, 0x79, 0x6B]), "header {c}");
        assert_eq!(h.color, Some([0xFF, 0xFF, 0xFF]), "header {c}");
    }

    // row fills, the default font stays the theme's
    for c in 0..2 {
        assert_eq!(s.style(3, c).fill, Some([0xFC, 0xE4, 0xEC]), "pink {c}");
        assert_eq!(s.style(4, c).fill, Some([0xE8, 0xF5, 0xE8]), "green {c}");
        assert_eq!(s.style(3, c).color, None);
        assert!(!s.style(3, c).bold);
    }

    // one bold red cell, its neighbour plain
    let red = s.style(5, 0);
    assert!(red.bold);
    assert_eq!(red.color, Some([0xB7, 0x1C, 0x1C]));
    assert_eq!(red.fill, None);
    assert_eq!(s.style(5, 1), CellStyle::default());
}

#[test]
fn editing_a_cell_replaces_the_style_from_the_file() {
    let mut wb = Workbook::open(&fixture("styles.xlsx"), Locale::German).unwrap();
    let mut s = wb.load_sheet(0).unwrap();
    let v = s.value(5, 0).clone();
    s.set(5, 0, v, None, CellStyle::default());
    assert_eq!(s.style(5, 0), CellStyle::default());
}

#[test]
fn big_sheets_keep_styles_alignment_and_merges() {
    let path = tmp("big_styles.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    let head = Format::new()
        .set_bold()
        .set_italic()
        .set_font_size(16)
        .set_align(FormatAlign::Center)
        .set_pattern(FormatPattern::Solid)
        .set_background_color(Color::RGB(0x123456));
    ws.merge_range(0, 0, 0, 2, "head", &head).unwrap();
    let right = Format::new().set_align(FormatAlign::Right);
    for r in 1..=PREVIEW_ROWS + 50 {
        ws.write_string(r, 0, "x").unwrap();
    }
    ws.write_string_with_format(PREVIEW_ROWS + 10, 1, "late", &right)
        .unwrap();
    wb.save(&path).unwrap();

    let mut wb = Workbook::open(&path, Locale::German).unwrap();
    let mut previewed = false;
    let s = wb.load_sheet_with_preview(0, |_| previewed = true).unwrap();
    assert!(previewed, "the streamed path was taken");

    let h = s.style(0, 0);
    assert!(h.bold && h.italic);
    assert_eq!(h.size, Some(160));
    assert_eq!(h.align, Some(HAlign::Center));
    assert_eq!(h.fill, Some([0x12, 0x34, 0x56]));
    assert_eq!(
        s.merged(0, 2),
        Some((CellPos::new(0, 0), CellPos::new(0, 2)))
    );
    assert_eq!(s.style(PREVIEW_ROWS + 10, 1).align, Some(HAlign::Right));
    assert_eq!(s.style(5, 0), CellStyle::default());
}

/// The formats fixture (written by openpyxl, saved by LibreOffice): a bold 14 pt title
/// merged over A1:C1, a white-on-teal bold header row, red italic text, a pink centred
/// cell and a right-aligned number.
fn check_formats_fixture(file: &str) {
    let mut wb = Workbook::open(&fixture(file), Locale::German).unwrap();
    let s = wb.load_sheet(0).unwrap();

    let title = s.style(0, 0);
    assert!(title.bold, "{file}");
    assert_eq!(title.size, Some(140), "{file}");
    assert_eq!(
        s.merged(0, 2),
        Some((CellPos::new(0, 0), CellPos::new(0, 2))),
        "{file}"
    );
    for c in 0..3 {
        let h = s.style(2, c);
        assert!(h.bold && !h.italic, "{file} header {c}");
        assert_eq!(h.fill, Some([0x00, 0x79, 0x6B]), "{file} header {c}");
        assert_eq!(h.color, Some([0xFF, 0xFF, 0xFF]), "{file} header {c}");
        assert_eq!(h.size, None, "{file} header {c}");
    }
    let note = s.style(3, 2);
    assert!(note.italic && !note.bold, "{file}");
    assert_eq!(note.color, Some([0xB7, 0x1C, 0x1C]), "{file}");
    assert_eq!(s.style(3, 1).align, Some(HAlign::Right), "{file}");
    let pens = s.style(4, 0);
    assert_eq!(pens.fill, Some([0xFC, 0xE4, 0xEC]), "{file}");
    assert_eq!(pens.align, Some(HAlign::Center), "{file}");
    for (r, c) in [(3, 0), (4, 1), (5, 0), (1, 1)] {
        assert_eq!(s.style(r, c), CellStyle::default(), "{file} ({r}, {c})");
    }
    assert_eq!(s.merged(3, 0), None, "{file}");

    let s = wb.load_sheet(1).unwrap();
    assert!(s.style(1, 1).bold, "{file}");
    assert_eq!(s.style(0, 0), CellStyle::default(), "{file}");
}

#[test]
fn formats_from_xlsx_written_by_libreoffice() {
    check_formats_fixture("formats.xlsx");
}

#[test]
fn formats_from_ods() {
    check_formats_fixture("formats.ods");
}

#[test]
fn ods_styles_inherit_and_columns_give_their_style_to_empty_cells() {
    let mut wb = Workbook::open(&fixture("native.ods"), Locale::German).unwrap();
    let s = wb.load_sheet(0).unwrap();
    let yellow = Some([0xFF, 0xFF, 0x00]);

    // a named style, and an automatic style based on it
    let named = s.style(0, 0);
    assert!(named.bold && !named.italic);
    assert_eq!(named.fill, yellow);
    let child = s.style(0, 2);
    assert!(child.bold && child.italic);
    assert_eq!(child.fill, yellow);

    // column B's default cell style
    for r in 0..3 {
        assert_eq!(s.style(r, 1).align, Some(HAlign::Right), "row {r}");
        assert_eq!(s.style(r, 1).color, Some([0x00, 0x00, 0xFF]), "row {r}");
    }
    assert_eq!(s.style(1, 0), CellStyle::default());
    assert_eq!(s.style(3, 2).fill, yellow);
    assert_eq!(s.style(4, 2), CellStyle::default());

    // merged over two repeated rows and two columns
    assert_eq!(
        s.merged(4, 1),
        Some((CellPos::new(3, 0), CellPos::new(4, 1)))
    );
    assert_eq!(s.layout().rows, [(1, 48.0), (2, 48.0)]);
    assert_eq!(s.layout().cols, [(1, 1, 192.0)]);
}

#[test]
fn formats_from_xls() {
    check_formats_fixture("formats.xls");
}

/// One `.xlsb` record: type and length as variable-length numbers, then the body.
fn xlsb_record(out: &mut Vec<u8>, typ: u16, body: &[u8]) {
    if typ < 0x80 {
        out.push(typ as u8);
    } else {
        out.extend([(typ & 0x7F) as u8 | 0x80, (typ >> 7) as u8]);
    }
    let mut len = body.len();
    loop {
        let b = (len & 0x7F) as u8;
        len >>= 7;
        out.push(if len > 0 { b | 0x80 } else { b });
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
}

/// The `.xlsb` records of a sheet or styles part: (type, body).
fn xlsb_records(data: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut it = data.iter().copied().peekable();
    while it.peek().is_some() {
        let mut byte = || it.next().unwrap();
        let b = byte();
        let typ = if b & 0x80 != 0 {
            u16::from(b & 0x7F) | (u16::from(byte() & 0x7F) << 7)
        } else {
            u16::from(b)
        };
        let mut len = 0usize;
        for i in 0..4 {
            let b = byte();
            len |= usize::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                break;
            }
        }
        let body = (0..len).map(|_| byte()).collect();
        out.push((typ, body));
    }
    out
}

/// A `BrtColor`: RGB (kind 2) or a theme colour (kind 3) with a tint.
fn xlsb_color(kind: u8, index: u8, tint: i16, rgb: [u8; 3]) -> Vec<u8> {
    let mut c = vec![1 | (kind << 1), index];
    c.extend(tint.to_le_bytes());
    c.extend([rgb[0], rgb[1], rgb[2], 0xFF]);
    c
}

/// The SheetJS-written `layout.xlsb` with formats: its styles part replaced by one
/// written from the MS-XLSB record layouts, and its cells pointed at those formats.
/// SheetJS writes the short cell records (without the column); they become long ones.
fn styled_xlsb() -> PathBuf {
    use std::io::{Read, Write};
    let auto = xlsb_color(0, 0, 0, [0, 0, 0]);
    let font = |twips: u16, italic: bool, bold: bool, color: &[u8]| {
        let mut b = Vec::new();
        b.extend(twips.to_le_bytes());
        b.extend((u16::from(italic) * 2).to_le_bytes());
        b.extend((if bold { 700u16 } else { 400 }).to_le_bytes());
        b.extend([0, 0, 0, 2, 0, 0]); // sss (2 bytes), underline, family, charset, unused
        b.extend_from_slice(color);
        b.push(0); // scheme
        b.extend(7u32.to_le_bytes());
        b.extend("Calibri".encode_utf16().flat_map(u16::to_le_bytes));
        b
    };
    let fill = |pattern: u32, fore: &[u8]| {
        let mut b = Vec::new();
        b.extend(pattern.to_le_bytes());
        b.extend_from_slice(fore);
        b.extend_from_slice(&auto);
        b.extend([0u8; 4 + 5 * 8 + 4]); // gradient type, five gradient numbers, no stops
        b
    };
    let xf = |font: u16, fill: u16, align: u16| {
        let mut b = Vec::new();
        for v in [0xFFFF, 0, font, fill, 0] {
            b.extend(u16::to_le_bytes(v));
        }
        b.extend([0, 0]); // rotation, indent
        b.extend(align.to_le_bytes());
        b.extend(0u16.to_le_bytes());
        b
    };
    let mut styles = Vec::new();
    xlsb_record(&mut styles, 0x0116, &[]); // BrtBeginStyleSheet
    xlsb_record(&mut styles, 0x0263, &4u32.to_le_bytes()); // BrtBeginFonts
    xlsb_record(&mut styles, 0x002B, &font(220, false, false, &auto));
    xlsb_record(&mut styles, 0x002B, &font(280, false, true, &auto));
    let white = xlsb_color(2, 0, 0, [0xFF, 0xFF, 0xFF]);
    xlsb_record(&mut styles, 0x002B, &font(220, false, true, &white));
    let accent2 = xlsb_color(3, 5, 0, [0, 0, 0]);
    xlsb_record(&mut styles, 0x002B, &font(220, true, false, &accent2));
    xlsb_record(&mut styles, 0x0264, &[]);
    xlsb_record(&mut styles, 0x025B, &4u32.to_le_bytes()); // BrtBeginFills
    xlsb_record(&mut styles, 0x002D, &fill(0, &auto));
    xlsb_record(&mut styles, 0x002D, &fill(17, &auto)); // gray125
    let teal = xlsb_color(2, 0, 0, [0x00, 0x79, 0x6B]);
    xlsb_record(&mut styles, 0x002D, &fill(1, &teal));
    let light = xlsb_color(3, 4, 26212, [0, 0, 0]); // accent 1, lighter 80 %
    xlsb_record(&mut styles, 0x002D, &fill(1, &light));
    xlsb_record(&mut styles, 0x025C, &[]);
    // a cell style format that must not count as a cell format
    xlsb_record(&mut styles, 0x0272, &1u32.to_le_bytes());
    xlsb_record(&mut styles, 0x002F, &xf(1, 2, 0));
    xlsb_record(&mut styles, 0x0273, &[]);
    xlsb_record(&mut styles, 0x0269, &6u32.to_le_bytes()); // BrtBeginCellXFs
    for (font, fill, align) in [
        (0, 0, 0),
        (1, 0, 0),
        (2, 2, 0),
        (3, 0, 0),
        (0, 3, 2),
        (0, 0, 3),
    ] {
        xlsb_record(&mut styles, 0x002F, &xf(font, fill, align));
    }
    xlsb_record(&mut styles, 0x026A, &[]);
    xlsb_record(&mut styles, 0x0117, &[]); // BrtEndStyleSheet

    let src = std::fs::File::open(fixture("layout.xlsb")).unwrap();
    let mut zip = zip::ZipArchive::new(src).unwrap();
    let path = tmp("styled.xlsb");
    let mut out = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        if name == "xl/styles.bin" {
            data = styles.clone();
        } else if name == "xl/worksheets/sheet1.bin" {
            let orig = std::mem::take(&mut data);
            let (mut row, mut col) = (0, 0);
            for (mut typ, mut body) in xlsb_records(&orig) {
                // cells name their column, or (short forms) follow the last one
                let at = match typ {
                    0 => {
                        row = u32::from_le_bytes(body[..4].try_into().unwrap());
                        col = u32::MAX;
                        None
                    }
                    1..=11 => {
                        col = u32::from_le_bytes(body[..4].try_into().unwrap());
                        Some(4)
                    }
                    12..=18 => {
                        // calamine reads only the long forms: write those
                        col = col.wrapping_add(1);
                        body.splice(0..0, col.to_le_bytes());
                        typ -= 11;
                        Some(4)
                    }
                    _ => None,
                };
                if let Some(at) = at {
                    let format: u8 = match (row, col) {
                        (0, 0) => 1,
                        (2, _) => 2,
                        (3, 2) => 3,
                        (4, 0) => 4,
                        (3, 1) => 5,
                        _ => 0,
                    };
                    body[at..at + 3].copy_from_slice(&[format, 0, 0]);
                }
                xlsb_record(&mut data, typ, &body);
            }
        }
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(&data).unwrap();
    }
    out.finish().unwrap();
    path
}

#[test]
fn formats_from_xlsb() {
    let mut wb = Workbook::open(&styled_xlsb(), Locale::German).unwrap();
    let s = wb.load_sheet(0).unwrap();

    let title = s.style(0, 0);
    assert!(title.bold);
    assert_eq!(title.size, Some(140));
    assert_eq!(
        title.fill, None,
        "the cell style format is not a cell format"
    );
    for c in 0..3 {
        let h = s.style(2, c);
        assert!(h.bold, "header {c}");
        assert_eq!(h.fill, Some([0x00, 0x79, 0x6B]), "header {c}");
        assert_eq!(h.color, Some([0xFF, 0xFF, 0xFF]), "header {c}");
        assert_eq!(h.size, None, "header {c}");
    }
    let note = s.style(3, 2);
    assert!(note.italic && !note.bold);
    assert_eq!(note.color, Some([0xC0, 0x50, 0x4D])); // theme accent 2
    let light = s.style(4, 0);
    assert_eq!(light.align, Some(HAlign::Center));
    let fill = light.fill.unwrap();
    for (got, want) in fill.iter().zip([0xDC, 0xE6, 0xF1]) {
        assert!(got.abs_diff(want) <= 1, "{fill:?}");
    }
    assert_eq!(s.style(3, 1).align, Some(HAlign::Right));
    assert_eq!(s.style(3, 0), CellStyle::default());
    assert_eq!(s.value(3, 1), &ferrosheet_core::CellValue::Number(12.5));
}
