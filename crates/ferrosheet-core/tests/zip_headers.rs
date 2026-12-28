//! A zip file describes each part twice: in front of its data and in the directory at
//! the end. Some programs write a different time, or a flag about where the sizes are
//! stored, into one of them. The content is unambiguous, so such files must open.
//! Files that contradict themselves in names or sizes must not.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use ferrosheet_core::{EditSession, Locale, Workbook};

/// Writes a fixture with the local header of every part changed. `edit` gets the header.
fn edited(name: &str, tag: &str, edit: impl Fn(&mut [u8])) -> PathBuf {
    let mut bytes = std::fs::read(fixture(name)).unwrap();
    let starts: Vec<usize> = {
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        (0..zip.len())
            .map(|i| zip.by_index_raw(i).unwrap().header_start() as usize)
            .collect()
    };
    for start in starts {
        edit(&mut bytes[start..]);
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("zip-headers");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{tag}-{name}"));
    std::fs::write(&path, bytes).unwrap();
    path
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The clock ticked between writing the two headers.
fn other_time(header: &mut [u8]) {
    header[10] ^= 1;
}

/// Checksum and sizes follow the data; only this header says so (flag bit 3).
fn sizes_after_data(header: &mut [u8]) {
    header[6] |= 8;
    header[14..26].fill(0);
}

/// Everything shown in the first sheet.
fn shown(path: &Path) -> Vec<String> {
    let mut wb = Workbook::open(path, Locale::Invariant).expect("opens");
    let sheet = wb.load_sheet(0).expect("loads");
    (0..sheet.rows)
        .flat_map(|r| (0..sheet.cols).map(move |c| (r, c)))
        .map(|(r, c)| sheet.display(r, c).to_string())
        .collect()
}

#[test]
fn harmless_differences_open() {
    for name in ["numbers.xlsx", "numbers.ods", "date.xlsb"] {
        let expected = shown(&fixture(name));
        assert!(expected.iter().any(|s| !s.is_empty()));
        let time = edited(name, "time", other_time);
        assert_eq!(shown(&time), expected, "{name}: time");
        let flag = edited(name, "flag", |h| {
            sizes_after_data(h);
            other_time(h);
        });
        assert_eq!(shown(&flag), expected, "{name}: flag");
    }
}

#[test]
fn such_a_file_can_be_edited_and_saved() {
    let path = edited("numbers.xlsx", "save", |h| {
        sizes_after_data(h);
        other_time(h);
    });
    let session = EditSession::open_xlsx(&path, Locale::Invariant).unwrap();
    session.save_xlsx(&path, &[]).unwrap();
    assert_eq!(shown(&path), shown(&fixture("numbers.xlsx")));
}

#[test]
fn contradicting_names_and_sizes_are_rejected() {
    type Edit = fn(&mut [u8]);
    let edits: [(&str, Edit); 3] = [
        ("name", |h| h[30] ^= 1),
        ("size", |h| h[22] ^= 1),
        ("checksum", |h| h[14] ^= 1),
    ];
    for (tag, edit) in edits {
        let path = edited("numbers.xlsx", tag, |h| {
            edit(h);
            other_time(h);
        });
        assert!(Workbook::open(&path, Locale::Invariant).is_err(), "{tag}");
    }
}
