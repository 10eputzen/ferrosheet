//! File → Export as PDF and Print: the current sheet or selection on pages set up as the
//! file says (A4 portrait by default). Printing opens the PDF in the system's viewer,
//! which brings the printer dialog.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui;
use ferrosheet_core::{CellPos, MAX_PAGES, Selection, Sheet, TooManyPages, paginate, write_pdf};

use super::App;
use crate::text;

/// Points per screen pixel at 100 % zoom: the grid shows 11 pt text at 13 px, so the
/// printout keeps the proportions of the screen.
const PT_PER_PX: f32 = 11.0 / 13.0;

/// A PDF being written in the background.
pub(super) struct PdfJob {
    rx: Receiver<Result<PathBuf, String>>,
    print: bool,
}

impl App {
    pub(super) fn export_pdf_dialog(&mut self, ctx: &egui::Context) {
        let Some(doc) = &self.doc else { return };
        let mut dialog = rfd::FileDialog::new().add_filter(text::pdf_filter(), &["pdf"]);
        if let Some(n) = doc.path.with_extension("pdf").file_name() {
            dialog = dialog.set_file_name(n.to_string_lossy());
        }
        if let Some(dir) = doc.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        if let Some(mut path) = dialog.save_file() {
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                path.set_extension("pdf");
            }
            self.export_pdf(ctx, path, false);
        }
    }

    /// Writes the PDF to the temp folder and opens it in the system's PDF viewer.
    pub(super) fn print(&mut self, ctx: &egui::Context) {
        let Some(doc) = &self.doc else { return };
        let stem = doc
            .path
            .file_stem()
            .map_or_else(|| "ferrosheet".into(), |s| s.to_string_lossy().into_owned());
        let dir = match print_dir(&mut self.print_dir) {
            Ok(dir) => dir.to_owned(),
            Err(e) => {
                self.pdf_failed(e.to_string());
                return;
            }
        };
        self.export_pdf(ctx, dir.join(format!("{stem}.pdf")), true);
    }

    /// Writes the selection (or, with a single cell selected, the whole sheet) of the
    /// current sheet to `path` in the background.
    pub(super) fn export_pdf(&mut self, ctx: &egui::Context, path: PathBuf, print: bool) {
        if self.pdf.is_some() {
            // Ctrl+P again while the last one is still being written
            self.status = Some((text::pdf_working().into(), f64::INFINITY));
            return;
        }
        let Some(doc) = &self.doc else { return };
        let Some(Some(v)) = doc.sheets.get(doc.active) else {
            return;
        };
        let now = ctx.input(|i| i.time);
        let Some((first, last)) = print_range(&v.sheet, &v.grid.selection) else {
            self.status = Some((text::nothing_to_print().into(), now));
            return;
        };
        let (mut widths, mut heights) = v
            .grid
            .sizes(first.col..last.col + 1, first.row..last.row + 1);
        widths
            .iter_mut()
            .chain(&mut heights)
            .for_each(|s| *s *= PT_PER_PX);
        let sheet = v.sheet.clone();
        let mut fonts = self.fonts.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let work = || {
                fonts.extend_for_sheet(&sheet);
                paginate(&sheet, first, last, &widths, &heights)
                    .map_err(|TooManyPages(n)| text::too_many_pages(n, MAX_PAGES))
                    .and_then(|pages| write_pdf(&pages, fonts.faces(), &sheet.name))
                    .and_then(|pdf| save(&path, &pdf, print))
                    .and_then(|path| {
                        if print {
                            open_in_viewer(&path)?;
                        }
                        Ok(path)
                    })
            };
            // a panic still ends in an error message, and the repaint below shows it
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err(text::pdf_failed().into()));
            let _ = tx.send(res);
            repaint.request_repaint();
        });
        self.pdf = Some(PdfJob { rx, print });
        self.status = Some((text::pdf_working().into(), f64::INFINITY));
    }

    pub(super) fn poll_pdf(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.pdf else { return };
        let res = match job.rx.try_recv() {
            Ok(res) => res,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(text::pdf_failed().into()),
        };
        let print = job.print;
        self.pdf = None;
        let now = ctx.input(|i| i.time);
        match res {
            Ok(_) if print => self.status = Some((text::pdf_opened().into(), now)),
            Ok(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.status = Some((text::pdf_saved(&name), now));
            }
            Err(e) => {
                self.status = None;
                self.pdf_failed(e);
            }
        }
    }

    /// A PDF is being written.
    #[cfg(test)]
    pub(super) fn pdf_busy(&self) -> bool {
        self.pdf.is_some()
    }

    fn pdf_failed(&mut self, e: String) {
        self.error = Some(e);
        self.error_title = Some(text::pdf_failed());
    }
}

/// What gets printed: a selection of several cells within the sheet, otherwise the
/// file's print area, otherwise the whole used range. `None` for an empty sheet.
fn print_range(sheet: &Sheet, sel: &Selection) -> Option<(CellPos, CellPos)> {
    if sheet.rows == 0 || sheet.cols == 0 {
        return None;
    }
    let last = CellPos::new(sheet.rows - 1, sheet.cols - 1);
    let (tl, br) = sel.bounds();
    if sel.cell_count() > 1 && tl.row <= last.row && tl.col <= last.col {
        let br = CellPos::new(br.row.min(last.row), br.col.min(last.col));
        return Some((tl, br));
    }
    // the file's print area, cut to the sheet
    if let Some((a, b)) = sheet.print_area()
        && a.row <= last.row
        && a.col <= last.col
    {
        let br = CellPos::new(b.row.min(last.row), b.col.min(last.col));
        return Some((a, br));
    }
    Some((CellPos::new(0, 0), last))
}

/// The folder for print PDFs, see [`print_dir`].
pub(super) struct PrintDir {
    dir: tempfile::TempDir,
    /// Device, inode and owner at creation, to tell our folder from one put in its place.
    #[cfg(unix)]
    id: (u64, u64, u32),
}

impl PrintDir {
    fn create() -> std::io::Result<Self> {
        let mut b = tempfile::Builder::new();
        b.prefix("ferrosheet-print-");
        #[cfg(unix)]
        b.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let dir = b.tempdir()?;
        #[cfg(unix)]
        let id = {
            use std::os::unix::fs::MetadataExt;
            let m = std::fs::symlink_metadata(dir.path())?;
            (m.dev(), m.ino(), m.uid())
        };
        Ok(PrintDir {
            dir,
            #[cfg(unix)]
            id,
        })
    }

    /// Still the folder this run created: not removed, and not replaced by another
    /// folder or a symlink under the same name.
    fn intact(&self) -> bool {
        let Ok(m) = std::fs::symlink_metadata(self.dir.path()) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            use std::os::unix::fs::PermissionsExt;
            // inode numbers get reused, so also owner and mode
            if (m.dev(), m.ino(), m.uid()) != self.id || m.permissions().mode() & 0o777 != 0o700 {
                return false;
            }
        }
        m.is_dir()
    }
}

/// The folder for print PDFs. Not a fixed name in the shared temp folder, where another
/// user could create it first (and read the PDFs or plant symlinks): a new folder with a
/// random name that only this user can open, kept for the rest of the run.
fn print_dir(slot: &mut Option<PrintDir>) -> std::io::Result<&Path> {
    // a new one when the system's temp cleaner removed it, or anything else took its place
    if !slot.as_ref().is_some_and(PrintDir::intact) {
        // whatever is at the old path now is not ours: leave it, do not clean it up
        if let Some(old) = slot.take() {
            let _ = old.dir.keep();
        }
        *slot = Some(PrintDir::create()?);
    }
    Ok(slot.as_ref().expect("set above").dir.path())
}

/// Writes `pdf` to `path`. For printing, a file still open in a viewer is not
/// overwritten: the next free name `stem (2).pdf`, `stem (3).pdf`, … is used instead.
fn save(path: &Path, pdf: &[u8], print: bool) -> Result<PathBuf, String> {
    let first = std::fs::write(path, pdf);
    if first.is_ok() || !print {
        return first.map(|()| path.to_owned()).map_err(|e| e.to_string());
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    for n in 2..100 {
        let p = path.with_file_name(format!("{stem} ({n}).pdf"));
        if std::fs::write(&p, pdf).is_ok() {
            return Ok(p);
        }
    }
    first.map(|()| path.to_owned()).map_err(|e| e.to_string())
}

/// Opens `path` with the program the system uses for PDFs.
fn open_in_viewer(path: &Path) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    open_with_system(path)
}

/// Windows: the shell's "open" verb, like a double-click. (explorer.exe would split a
/// file name at commas.)
#[cfg(windows)]
fn open_with_system(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let verb = wide("open".as_ref());
    let file = wide(path.as_os_str());
    // SW_SHOWNORMAL
    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    // values up to 32 are error codes
    if res as usize > 32 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

#[cfg(not(windows))]
fn open_with_system(path: &Path) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = std::process::Command::new(program)
        .arg(path)
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    // reap it, so no finished process lingers until ferrosheet quits
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosheet_core::{CellValue, Locale};

    fn sheet(rows: u32, cols: u32) -> Sheet {
        let cells = vec![CellValue::Number(1.0); (rows * cols) as usize];
        Sheet::from_cells("S".into(), rows, cols, cells, Locale::Invariant)
    }

    fn sel(a: (u32, u32), b: (u32, u32)) -> Selection {
        Selection {
            anchor: CellPos::new(a.0, a.1),
            cursor: CellPos::new(b.0, b.1),
        }
    }

    #[test]
    fn print_folder_is_private_and_not_predictable() {
        let mut slot = None;
        let dir = print_dir(&mut slot).unwrap().to_owned();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("ferrosheet-print-") && name.len() > "ferrosheet-print-".len());
        // the same folder for the rest of the run
        assert_eq!(print_dir(&mut slot).unwrap(), dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::symlink_metadata(&dir)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        // a second run gets a different folder
        let mut other = None;
        assert_ne!(print_dir(&mut other).unwrap(), dir);
        // gone after a temp cleanup: a new one
        std::fs::remove_dir(&dir).unwrap();
        let again = print_dir(&mut slot).unwrap().to_owned();
        assert!(again.is_dir());
        // someone else's folder under the same name is not used (Unix: shared temp folder)
        #[cfg(unix)]
        {
            std::fs::remove_dir(&again).unwrap();
            std::fs::create_dir(&again).unwrap();
            let third = print_dir(&mut slot).unwrap().to_owned();
            assert_ne!(third, again);
            // and not deleted along with the run's folder
            assert!(again.is_dir());
            std::fs::remove_dir(&again).unwrap();
        }
    }

    #[test]
    fn prints_the_selection_or_the_whole_sheet() {
        let s = sheet(10, 5);
        let all = Some((CellPos::new(0, 0), CellPos::new(9, 4)));
        assert_eq!(print_range(&s, &sel((3, 3), (3, 3))), all);
        assert_eq!(
            print_range(&s, &sel((1, 1), (2, 2))),
            Some((CellPos::new(1, 1), CellPos::new(2, 2)))
        );
        // a selection reaching past the used range is cut to it
        assert_eq!(
            print_range(&s, &sel((8, 3), (20, 9))),
            Some((CellPos::new(8, 3), CellPos::new(9, 4)))
        );
        // a selection outside the used range prints the sheet
        assert_eq!(print_range(&s, &sel((20, 0), (30, 2))), all);
        assert_eq!(
            print_range(&Sheet::empty("E".into()), &sel((0, 0), (2, 2))),
            None
        );
        // without a selection, the file's print area, cut to the used range
        let area = s
            .clone()
            .with_print_area(Some((CellPos::new(2, 1), CellPos::new(40, 3))));
        assert_eq!(
            print_range(&area, &sel((0, 0), (0, 0))),
            Some((CellPos::new(2, 1), CellPos::new(9, 3)))
        );
        assert_eq!(
            print_range(&area, &sel((1, 1), (2, 2))),
            Some((CellPos::new(1, 1), CellPos::new(2, 2)))
        );
        let outside = s.with_print_area(Some((CellPos::new(50, 0), CellPos::new(60, 1))));
        assert_eq!(print_range(&outside, &sel((0, 0), (0, 0))), all);
    }
}
