//! Paper, orientation, margins, scaling and print area are read from `.xlsx` files.

use std::path::{Path, PathBuf};

use ferrosheet_core::{A4, CellPos, Locale, PageSetup, Workbook, paginate};
use rust_xlsxwriter::{Format, Workbook as Writer};

fn tmp(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(dir).unwrap();
    dir.join(name)
}

#[test]
fn page_setup_and_print_area_are_read() {
    let path = tmp("page-setup.xlsx");
    let mut wb = Writer::new();
    let ws = wb.add_worksheet();
    ws.set_name("My Sheet").unwrap();
    for r in 0..20 {
        for c in 0..6 {
            ws.write_number(r, c, f64::from(r * 10 + c as u32)).unwrap();
        }
    }
    ws.set_landscape();
    ws.set_paper_size(8); // A3
    ws.set_margins(0.5, 0.25, 1.0, 1.0, 0.3, 0.3);
    ws.set_print_scale(80);
    ws.set_print_area(1, 1, 9, 3).unwrap();
    let plain = wb.add_worksheet();
    plain.set_name("Plain").unwrap();
    plain.write_with_format(0, 0, 1, &Format::new()).unwrap();
    wb.save(&path).unwrap();

    let mut book = Workbook::open(&path, Locale::Invariant).unwrap();
    let s = book.load_sheet(0).unwrap();
    let setup = s.page_setup();
    assert!(setup.landscape);
    assert_eq!(setup.paper, (841.89, 1190.55));
    assert_eq!(setup.margins, [36.0, 18.0, 72.0, 72.0]);
    assert!((setup.scale - 0.8).abs() < 1e-6);
    assert_eq!(setup.fit, None);
    assert_eq!(
        s.print_area(),
        Some((CellPos::new(1, 1), CellPos::new(9, 3)))
    );
    // the PDF pages get the paper turned to landscape
    let (a, b) = s.print_area().unwrap();
    let pages = paginate(&s, a, b, &[50.0; 3], &[15.0; 9]).unwrap();
    assert_eq!(pages[0].size, (1190.55, 841.89));
    assert_eq!(pages[0].area.x, 36.0);

    // a sheet without settings prints A4 portrait, the whole used range
    let p = book.load_sheet(1).unwrap();
    assert_eq!(p.print_area(), None);
    assert_eq!(*p.page_setup(), PageSetup::default());
    assert_eq!(p.page_setup().size(), A4);
}

#[test]
fn fit_to_pages_is_read() {
    let path = tmp("page-setup-fit.xlsx");
    let mut wb = Writer::new();
    let ws = wb.add_worksheet();
    ws.write_number(0, 0, 1).unwrap();
    ws.set_print_fit_to_pages(1, 0);
    wb.save(&path).unwrap();

    let s = Workbook::open(&path, Locale::Invariant)
        .unwrap()
        .load_sheet(0)
        .unwrap();
    assert_eq!(s.page_setup().fit, Some((1, 0)));
}
