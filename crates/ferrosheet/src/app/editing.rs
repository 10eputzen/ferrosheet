//! Editing and saving. Changes are queued until the IronCalc model is ready (it is
//! built on the first edit, in the background), then applied, and the cells they touch
//! are copied back into the sheets on screen.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::{self, Color32, ViewportCommand};
use ferrosheet_core::{
    AutoFilter, CellPos, EditSession, Fill, HAlign, Lines, NumberFormat, Query, Selection, Sheet,
    SheetFilter, SortKey, SortRange, StyleChange, ref_text, splice, write_csv, xlsx_filter,
};

use super::{App, Doc, SheetView};
use crate::grid::{self, CellEdit};
use crate::text;

pub(super) enum Op {
    Input {
        sheet: usize,
        pos: CellPos,
        text: String,
    },
    Clear {
        sheet: usize,
        sel: Selection,
    },
    Style {
        sheet: usize,
        sel: Selection,
        change: StyleChange,
    },
    Paste {
        sheet: usize,
        sel: Selection,
        text: String,
    },
    /// Pastes cells copied here (`from` on `from_sheet`) with formulas and formatting.
    PasteCopied {
        from_sheet: usize,
        from: Selection,
        sheet: usize,
        sel: Selection,
    },
    /// The fill handle of `src` was dragged: continue it as `fill` says.
    Fill {
        sheet: usize,
        src: Selection,
        fill: Fill,
    },
    /// Fill down (rows) or right (columns): copy the first line over the selection.
    FillCopy {
        sheet: usize,
        sel: Selection,
        lines: Lines,
    },
    /// Sorts the rows of `range` by one or more key columns.
    Sort {
        sheet: usize,
        range: SortRange,
        keys: Vec<SortKey>,
        case_sensitive: bool,
    },
    /// Names the cells `sel` on `sheet` (workbook-wide).
    DefineName {
        name: String,
        sheet: usize,
        sel: Selection,
    },
    /// Inserts (`insert`) or deletes `count` rows or columns at `at`.
    Lines {
        sheet: usize,
        lines: Lines,
        insert: bool,
        at: u32,
        count: u32,
    },
    /// Find & Replace: one cell (`cell`) or every match in `sheets`.
    Replace {
        sheets: Vec<usize>,
        cell: Option<(usize, CellPos)>,
        query: Query,
        with: String,
    },
    Undo,
    Redo,
    AddSheet,
    RenameSheet {
        sheet: usize,
        name: String,
    },
    DeleteSheet {
        sheet: usize,
    },
    Save {
        path: PathBuf,
        then: Option<After>,
        /// Ask first when overwriting the file would lose something.
        ask: bool,
    },
}

/// Cells copied in this document and the text that went to the clipboard with them.
pub(super) struct Copied {
    pub(super) sheet: usize,
    pub(super) sel: Selection,
    pub(super) text: String,
}

impl Copied {
    /// Whether `pasted` is still what this copy put on the clipboard (the system may
    /// have changed the line breaks).
    fn matches(&self, pasted: &str) -> bool {
        let norm = |t: &str| t.replace("\r\n", "\n").trim_end_matches('\n').to_owned();
        norm(&self.text) == norm(pasted)
    }
}

/// What to do once unsaved changes are saved or discarded.
#[derive(Clone)]
pub(super) enum After {
    Close,
    Open(PathBuf),
    /// Restart into a downloaded update.
    Restart,
}

#[derive(Default)]
pub(super) enum Engine {
    /// Nothing edited yet.
    #[default]
    Idle,
    /// Loading the remaining sheets the model is built from.
    WaitingForSheets,
    Building(Receiver<Result<EditSession, String>>),
    Ready(Box<EditSession>),
    /// The file cannot be edited; why.
    Failed(String),
}

/// Text and fill colours offered in the format bar.
const COLORS: [[u8; 3]; 9] = [
    [0, 0, 0],
    [192, 0, 0],
    [255, 0, 0],
    [255, 192, 0],
    [255, 255, 0],
    [146, 208, 80],
    [0, 176, 80],
    [0, 112, 192],
    [112, 48, 160],
];

/// Standard font sizes (in points) offered in the format bar and Format menu.
pub(super) const FONT_SIZES: [u16; 12] = [8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 36];

/// A sheet's filter as saving writes it (see [`SheetFilter`]).
struct SavedFilter {
    filter: Option<AutoFilter>,
    hidden: BTreeSet<u32>,
    shown: Option<(u32, u32)>,
}

fn sheet_filters(filters: &[Option<SavedFilter>]) -> Vec<Option<SheetFilter<'_>>> {
    filters
        .iter()
        .map(|f| {
            f.as_ref().map(|f| SheetFilter {
                filter: f.filter.as_ref(),
                hidden: &f.hidden,
                shown: f.shown,
            })
        })
        .collect()
}

/// What saving `doc` as `.xlsx` now would drop from its file.
fn losses(doc: &Doc) -> Vec<ferrosheet_core::Loss> {
    let Engine::Ready(s) = &doc.engine else {
        return Vec::new();
    };
    s.losses(&sheet_filters(&filters_to_save(doc)))
}

/// Per sheet, the filter to add to the saved file: the engine drops filters. Sheets not
/// opened here keep the filter of the original file (read before it is overwritten); the
/// engine keeps their hidden rows itself. Rows the file's filter hid stay hidden in the
/// engine too, so they are shown again where the filter here no longer hides them.
fn filters_to_save(doc: &Doc) -> Vec<Option<SavedFilter>> {
    let from_file = is_xlsx(&doc.path);
    doc.sheets
        .iter()
        .zip(&doc.source)
        .map(|(v, src)| {
            let file = src
                .filter(|_| from_file)
                .and_then(|i| xlsx_filter(&doc.path, i));
            let Some(v) = v else {
                return Some(SavedFilter {
                    filter: Some(file?),
                    hidden: BTreeSet::new(),
                    shown: None,
                });
            };
            let filter = v.filter.clone();
            let shown = filter
                .as_ref()
                .or(file.as_ref())
                .and_then(AutoFilter::data_rows);
            if filter.is_none() && shown.is_none() {
                return None;
            }
            let hidden = filter
                .as_ref()
                .map(|f| f.hidden_rows(&v.sheet))
                .unwrap_or_default();
            Some(SavedFilter {
                filter,
                hidden,
                shown,
            })
        })
        .collect()
}

/// Files saved in place; everything else is saved as a new `.xlsx`. A text file
/// holds one sheet, so once sheets were added it becomes a workbook.
fn saves_in_place(doc: &Doc) -> bool {
    let ext = doc
        .path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match ext.as_deref() {
        Some("xlsx") => true,
        _ => doc.text_format.is_some() && doc.names.len() == 1,
    }
}

fn is_xlsx(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        matches!(
            e.to_string_lossy().to_ascii_lowercase().as_str(),
            "xlsx" | "xlsm"
        )
    })
}

/// Writes the cells the session may have changed into the sheet on screen.
fn refresh(v: &mut SheetView, s: &EditSession, idx: usize) {
    let updates = s.updates(idx);
    if updates.is_empty() {
        return;
    }
    v.summary = None;
    let sheet = Arc::make_mut(&mut v.sheet);
    for u in updates {
        v.formulas.remove(&(u.row, u.col));
        sheet.set(u.row, u.col, u.value, u.formatted, u.style);
    }
    v.formulas.extend(s.formulas(idx));
    v.sync_filter_hidden();
}

/// Shows sheets whose rows or columns moved anew from the model.
fn rebuild_moved(doc: &mut Doc) {
    let Engine::Ready(s) = &mut doc.engine else {
        return;
    };
    for idx in s.take_moved() {
        if let Some(Some(v)) = doc.sheets.get_mut(idx) {
            let (sheet, formulas) = s.snapshot(idx);
            v.sheet = Arc::new(sheet);
            v.summary = None;
            v.formulas = formulas;
            v.formulas_loaded = true;
            v.sync_filter_hidden();
        }
    }
}

pub(super) fn refresh_sheet(doc: &mut Doc, idx: usize) {
    if let (Engine::Ready(s), Some(Some(v))) = (&doc.engine, doc.sheets.get_mut(idx)) {
        refresh(v, s, idx);
    }
}

/// Follows the model's sheet list after adding, renaming, deleting or undoing one.
/// Sheets keep their view (selection, widths); a sheet the viewer never had (a new one,
/// or one brought back by undo) is taken from the model. A new sheet becomes active.
fn sync_sheets(doc: &mut Doc) {
    let Engine::Ready(s) = &doc.engine else {
        return;
    };
    doc.names = s.sheet_names();
    let ids = s.sheet_ids();
    if ids == doc.ids {
        return;
    }
    let active_id = doc.ids.get(doc.active).copied();
    let mut old: Vec<_> = doc
        .ids
        .drain(..)
        .zip(doc.sheets.drain(..).zip(doc.source.drain(..)))
        .collect();
    let mut added = None;
    for (pos, &id) in ids.iter().enumerate() {
        match old.iter().position(|o| o.0 == id) {
            Some(k) => {
                let (_, (view, source)) = old.swap_remove(k);
                doc.sheets.push(view);
                doc.source.push(source);
            }
            None => {
                let (sheet, formulas) = s.snapshot(pos);
                let mut v = SheetView::new(Arc::new(sheet));
                v.formulas = formulas;
                v.formulas_loaded = true;
                doc.sheets.push(Some(v));
                doc.source.push(None);
                added.get_or_insert(pos);
            }
        }
    }
    doc.ids = ids;
    doc.active = added
        .or_else(|| active_id.and_then(|a| doc.ids.iter().position(|&i| i == a)))
        .unwrap_or(doc.active)
        .min(doc.ids.len().saturating_sub(1));
}

/// Moves row heights and column widths with inserted or deleted lines; `undo` when the
/// change is being taken back. The sizes of deleted lines are kept for their undo, one
/// entry per deletion on the undo stack.
fn move_sizes(
    doc: &mut Doc,
    sheet: Option<usize>,
    lines: Lines,
    insert: bool,
    at: u32,
    count: u32,
    undo: bool,
) {
    let view = sheet
        .and_then(|i| doc.sheets.get_mut(i))
        .and_then(|v| v.as_mut());
    let grid = match view {
        Some(v) => {
            // The AutoFilter range moves with its table; `rebuild_moved` hides its rows anew.
            if let Some(f) = &mut v.filter
                && !f.shift_lines(lines, insert != undo, at, count)
            {
                v.filter = None;
            }
            Some(&mut v.grid)
        }
        None => None,
    };
    if insert != undo {
        // Lines come in: new ones, a redone insertion, or deleted ones coming back
        let restore = if undo { doc.removed.pop() } else { None };
        if let Some(g) = grid {
            g.insert_lines(lines, at, count, restore);
        }
    } else {
        let gone = grid
            .map(|g| g.delete_lines(lines, at, count))
            .unwrap_or_default();
        if !undo {
            doc.removed.push(gone);
        }
    }
}

impl App {
    pub(super) fn dirty(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.dirty)
    }

    /// Queues a change; the first one starts building the model.
    pub(super) fn queue(&mut self, ctx: &egui::Context, op: Op) {
        let Some(doc) = &mut self.doc else { return };
        // Say why instead of silently ignoring the change.
        if let Engine::Failed(why) = &doc.engine {
            self.error = Some(why.clone());
            self.error_title = Some(text::edit_failed());
            return;
        }
        if !matches!(op, Op::Save { .. }) {
            doc.dirty = true;
        }
        // Rows, columns or sheets move: the copied cells are no longer where they were.
        if matches!(
            op,
            Op::Lines { .. } | Op::DeleteSheet { .. } | Op::Undo | Op::Redo
        ) {
            doc.copied = None;
        }
        doc.pending.push_back(op);
        if matches!(doc.engine, Engine::Idle) {
            if is_xlsx(&doc.path) {
                let (tx, rx) = channel();
                let (path, ctx) = (doc.path.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(EditSession::open_xlsx(&path, text::locale()));
                    ctx.request_repaint();
                });
                doc.engine = Engine::Building(rx);
            } else {
                doc.request_missing();
                doc.engine = Engine::WaitingForSheets;
            }
        }
        self.poll_engine(ctx);
    }

    /// Moves the model along: build it once all sheets are there, take it when it is
    /// ready, apply what is queued.
    pub(super) fn poll_engine(&mut self, ctx: &egui::Context) {
        let Some(doc) = &mut self.doc else { return };
        match &doc.engine {
            Engine::WaitingForSheets
                if !doc.names.is_empty()
                    && doc
                        .sheets
                        .iter()
                        .all(|v| v.as_ref().is_some_and(|v| v.formulas_loaded)) =>
            {
                let sheets: Vec<_> = doc
                    .sheets
                    .iter()
                    .flatten()
                    .map(|v| (Arc::clone(&v.sheet), v.formulas.clone()))
                    .collect();
                let (tx, rx) = channel();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let refs: Vec<_> = sheets.iter().map(|(s, f)| (&**s, f)).collect();
                    let _ = tx.send(EditSession::from_sheets(&refs, text::locale()));
                    ctx.request_repaint();
                });
                doc.engine = Engine::Building(rx);
            }
            Engine::Building(rx) => match rx.try_recv() {
                Ok(Ok(s)) => {
                    doc.ids = s.sheet_ids();
                    doc.engine = Engine::Ready(Box::new(s));
                    sync_sheets(doc);
                    for idx in 0..doc.sheets.len() {
                        refresh_sheet(doc, idx);
                    }
                }
                Ok(Err(e)) => self.edit_failed(e),
                Err(TryRecvError::Disconnected) => self.edit_failed(String::new()),
                Err(TryRecvError::Empty) => {}
            },
            _ => {}
        }
        self.flush(ctx);
    }

    fn edit_failed(&mut self, e: String) {
        let why = text::cannot_edit(&e);
        if let Some(doc) = &mut self.doc {
            doc.engine = Engine::Failed(why.clone());
            doc.pending.clear();
            doc.dirty = false;
            for v in doc.sheets.iter_mut().flatten() {
                v.grid.edit = None;
            }
        }
        self.error = Some(why);
        self.error_title = Some(text::edit_failed());
    }

    fn flush(&mut self, ctx: &egui::Context) {
        loop {
            let Some(doc) = &mut self.doc else { return };
            let Engine::Ready(s) = &mut doc.engine else {
                return;
            };
            let Some(op) = doc.pending.pop_front() else {
                return;
            };
            // Row heights and column widths to move with inserted/deleted lines.
            let mut sizes = None;
            let mut stepped = None;
            let result = match op {
                Op::Input { sheet, pos, text } => s.set_input(sheet, pos.row, pos.col, &text),
                Op::Paste { sheet, sel, text } => s.paste(sheet, &sel, &text).map(|pasted| {
                    if let Some(Some(v)) = doc.sheets.get_mut(sheet) {
                        v.grid.selection = pasted;
                    }
                }),
                Op::PasteCopied {
                    from_sheet,
                    from,
                    sheet,
                    sel,
                } => s
                    .paste_copied(from_sheet, &from, sheet, &sel)
                    .map(|pasted| {
                        if let Some(Some(v)) = doc.sheets.get_mut(sheet) {
                            v.grid.selection = pasted;
                        }
                    }),
                Op::Fill { sheet, src, fill } => s.fill(sheet, &src, fill).map(|covered| {
                    if let Some(Some(v)) = doc.sheets.get_mut(sheet) {
                        v.grid.selection = covered;
                    }
                }),
                Op::FillCopy { sheet, sel, lines } => s.fill_copy(sheet, &sel, lines).map(|_| ()),
                Op::Sort {
                    sheet,
                    range,
                    keys,
                    case_sensitive,
                } => s
                    .sort_multi(sheet, &range.rows(), &keys, case_sensitive)
                    .map(|_| {
                        if let Some(Some(v)) = doc.sheets.get_mut(sheet) {
                            v.grid.selection = range.area;
                        }
                        let (tl, br) = range.rows().bounds();
                        let cols = keys
                            .iter()
                            .map(|k| ferrosheet_core::column_name(k.col))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let msg = text::sorted(br.row - tl.row + 1, &cols, range.header);
                        self.status = Some((msg, f64::NAN));
                        ctx.request_repaint();
                    }),
                Op::Lines {
                    sheet,
                    lines,
                    insert,
                    at,
                    count,
                } => {
                    let r = if insert {
                        s.insert_lines(sheet, lines, at, count)
                    } else {
                        s.delete_lines(sheet, lines, at, count)
                    };
                    if r.is_ok() {
                        sizes = Some((Some(sheet), lines, insert, at, count, false));
                    }
                    r
                }
                Op::DefineName { name, sheet, sel } => s
                    .define_name(&name, sheet, &sel)
                    .map(|()| doc.defined = s.defined_names()),
                Op::Clear { sheet, sel } => s.clear(sheet, &sel),
                Op::Style { sheet, sel, change } => s.set_style(sheet, &sel, change),
                Op::Replace {
                    sheets,
                    cell,
                    query,
                    with,
                } => {
                    let one = cell.map(|c| [c]);
                    let r = s.replace(&sheets, one.as_ref().map(|c| &c[..]), &query, &with);
                    if let Ok(n) = r {
                        self.status = Some((text::replaced(n), f64::NAN));
                        self.search.after_replace = cell.is_some();
                        ctx.request_repaint();
                    }
                    r.map(|_| ())
                }
                Op::Undo | Op::Redo => {
                    let undo = matches!(op, Op::Undo);
                    if undo {
                        s.undo()
                    } else {
                        s.redo()
                    };
                    stepped = s.take_stepped_lines().map(|c| (c, undo));
                    // The step may have been a new name.
                    if is_xlsx(&doc.path) || !s.defined_names().is_empty() {
                        doc.defined = s.defined_names();
                    }
                    Ok(())
                }
                Op::AddSheet => s.add_sheet(),
                Op::RenameSheet { sheet, name } => s.rename_sheet(sheet, &name),
                Op::DeleteSheet { sheet } => s.delete_sheet(sheet),
                Op::Save { path, then, ask } => {
                    let losses = if ask { losses(doc) } else { Vec::new() };
                    if losses.iter().any(|l| !doc.accepted.contains(l)) {
                        self.lossy = Some((losses, then));
                        continue;
                    }
                    self.write(ctx, path, then);
                    continue;
                }
            };
            sync_sheets(doc);
            if let Some((c, undo)) = stepped {
                let sheet = doc.ids.iter().position(|&id| id == c.sheet_id);
                sizes = Some((sheet, c.lines, c.insert, c.at, c.count, undo));
            }
            if let Some((sheet, lines, insert, at, count, undo)) = sizes {
                move_sizes(doc, sheet, lines, insert, at, count, undo);
            }
            rebuild_moved(doc);
            for idx in 0..doc.sheets.len() {
                refresh_sheet(doc, idx);
            }
            self.search.dirty = true;
            if let Err(e) = result {
                self.error = Some(e);
                self.error_title = Some(text::edit_failed());
            }
        }
    }

    fn write(&mut self, ctx: &egui::Context, path: PathBuf, then: Option<After>) {
        let Some(doc) = &mut self.doc else { return };
        let Engine::Ready(s) = &doc.engine else {
            return;
        };
        let as_text = path == doc.path && !is_xlsx(&path);
        let filters = filters_to_save(doc);
        let result = match (as_text, doc.text_format, doc.sheets.first()) {
            (true, Some(format), Some(Some(v))) => write_text(&path, &v.sheet, format),
            _ => s.save_xlsx(&path, &sheet_filters(&filters)),
        };
        match result {
            Ok(()) => {
                if !as_text {
                    doc.accepted = s.losses(&sheet_filters(&filters));
                }
                if path != doc.path {
                    doc.text_format = None;
                    self.recent.push(&path);
                    doc.path = path;
                }
                doc.dirty = false;
                self.status = Some((text::saved().into(), ctx.input(|i| i.time)));
                match then {
                    Some(After::Close) => {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    Some(After::Open(p)) => self.open(ctx, p),
                    Some(After::Restart) => self.restart_for_update(ctx),
                    None => {}
                }
            }
            Err(e) => {
                self.error = Some(e);
                self.error_title = Some(text::save_failed());
            }
        }
    }

    /// Ctrl+S: in place for xlsx and text files, otherwise "Save as".
    pub(super) fn save(&mut self, ctx: &egui::Context, then: Option<After>) {
        let Some(doc) = &self.doc else { return };
        if !doc.dirty {
            return;
        }
        if saves_in_place(doc) {
            let path = doc.path.clone();
            let ask = is_xlsx(&path);
            self.queue(ctx, Op::Save { path, then, ask });
        } else {
            self.save_as(ctx, then);
        }
    }

    pub(super) fn save_as(&mut self, ctx: &egui::Context, then: Option<After>) {
        let Some(doc) = &self.doc else { return };
        let mut dialog = rfd::FileDialog::new().add_filter(text::xlsx_filter(), &["xlsx"]);
        if doc.path.as_os_str().is_empty() {
            dialog = dialog.set_file_name(format!("{}.xlsx", text::untitled()));
        } else {
            let name = doc.path.with_extension("xlsx");
            if let Some(n) = name.file_name() {
                dialog = dialog.set_file_name(n.to_string_lossy());
            }
            if let Some(dir) = doc.path.parent() {
                dialog = dialog.set_directory(dir);
            }
        }
        if let Some(mut path) = dialog.save_file() {
            if !is_xlsx(&path) {
                path.set_extension("xlsx");
            }
            self.queue(
                ctx,
                Op::Save {
                    path,
                    then,
                    ask: false,
                },
            );
        }
    }

    /// Overwrite an .xlsx anyway, save a copy instead, or cancel.
    pub(super) fn lossy_modal(&mut self, ctx: &egui::Context) {
        let Some((losses, then)) = self.lossy.clone() else {
            return;
        };
        let file = self
            .doc
            .as_ref()
            .map(|d| {
                if d.path.as_os_str().is_empty() {
                    text::untitled().to_owned()
                } else {
                    d.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                }
            })
            .unwrap_or_default();
        let mut choice = None;
        let resp = egui::Modal::new(egui::Id::unique("lossy_save")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading(text::lossy_title());
            ui.label(text::lossy_question(&file, &losses));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(text::save_copy()).clicked() {
                    choice = Some(true);
                }
                if ui.button(text::save_anyway()).clicked() {
                    choice = Some(false);
                }
                if ui.button(text::cancel()).clicked() {
                    self.lossy = None;
                }
            });
        });
        if resp.should_close() {
            self.lossy = None;
        }
        if let Some(copy) = choice {
            self.lossy = None;
            if copy {
                self.save_as(ctx, then);
            } else if let Some(doc) = &self.doc {
                let path = doc.path.clone();
                self.queue(
                    ctx,
                    Op::Save {
                        path,
                        then,
                        ask: false,
                    },
                );
            }
        }
    }

    /// Opening another file or closing with unsaved changes asks first.
    pub(super) fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(after) = self.confirm.clone() else {
            return;
        };
        let file = self
            .doc
            .as_ref()
            .map(|d| {
                if d.path.as_os_str().is_empty() {
                    text::untitled().to_owned()
                } else {
                    d.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                }
            })
            .unwrap_or_default();
        let mut choice = None;
        let resp = egui::Modal::new(egui::Id::unique("unsaved")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(text::unsaved_title());
            ui.label(text::save_question(&file));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(text::save()).clicked() {
                    choice = Some(true);
                }
                if ui.button(text::discard()).clicked() {
                    choice = Some(false);
                }
                if ui.button(text::cancel()).clicked() {
                    self.confirm = None;
                }
            });
        });
        if resp.should_close() {
            self.confirm = None;
        }
        match choice {
            Some(true) => {
                self.confirm = None;
                self.save(ctx, Some(after));
            }
            Some(false) => {
                self.confirm = None;
                if let Some(d) = &mut self.doc {
                    d.dirty = false;
                }
                match after {
                    After::Close => {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    After::Open(p) => self.open(ctx, p),
                    After::Restart => self.restart_for_update(ctx),
                }
            }
            None => {}
        }
    }

    // ---- cell editor -------------------------------------------------------

    /// Opens the editor on the cursor cell, with `typed` replacing the content.
    pub(super) fn start_edit(&mut self, typed: Option<String>) {
        let Some(doc) = &mut self.doc else { return };
        // Say why instead of silently ignoring the key or click.
        if let Engine::Failed(why) = &doc.engine {
            self.error = Some(why.clone());
            self.error_title = Some(text::edit_failed());
            return;
        }
        let idx = doc.active;
        let session = match &doc.engine {
            Engine::Ready(s) => Some(s),
            _ => None,
        };
        let Some(Some(v)) = doc.sheets.get_mut(idx) else {
            return;
        };
        // Without the formulas the editor would start with a result and overwrite the
        // formula behind it. They arrive a moment after the values.
        if session.is_none() && !v.formulas_loaded {
            self.status = Some((text::formulas_loading().into(), f64::NAN));
            return;
        }
        let pos = v.grid.selection.cursor;
        let original = match session {
            Some(s) => s.content(idx, pos.row, pos.col),
            None => v
                .formulas
                .get(&(pos.row, pos.col))
                .cloned()
                .unwrap_or_else(|| v.sheet.display(pos.row, pos.col).into_owned()),
        };
        let text = typed.unwrap_or_else(|| original.clone());
        v.grid.edit = Some(CellEdit::new(pos, original, text));
    }

    /// AutoSum (Σ, Alt+=): `=SUM(…)` over the numbers above the cursor, or left of it,
    /// with the editor left open so a click on cells can change the range.
    pub(super) fn autosum(&mut self) {
        let Some(v) = self.active_view() else { return };
        let pos = v.grid.selection.cursor;
        let range = v.sheet.autosum_range(pos).map(|(a, b)| ref_text(a, b));
        let reference = range.unwrap_or_default();
        let len = reference.chars().count();
        self.start_edit(Some(format!("=SUM({reference})")));
        if let Some(e) = self.active_view().and_then(|v| v.grid.edit.as_mut()) {
            // the range is the slot a click replaces, like a reference just pointed at
            e.point = (len > 0).then_some((5, 5 + len));
            e.cursor = Some(5 + len);
        }
    }

    /// Types `s` into the open cell editor at the text cursor.
    pub(super) fn insert_in_editor(&mut self, ctx: &egui::Context, s: &str) {
        let Some(e) = self.active_view().and_then(|v| v.grid.edit.as_mut()) else {
            return;
        };
        let id = e.editor_id();
        let n = e.text.chars().count();
        let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
        let (start, end) = state.cursor.char_range().map_or((n, n), |r| {
            let r = r.as_sorted_char_range();
            (r.start.0.min(n), r.end.0.min(n))
        });
        let end = splice(&mut e.text, start, end, s);
        e.point = None;
        let at = egui::text::CCursor::new(end);
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(at)));
        state.store(ctx, id);
    }

    /// Closes the editor and stores what was typed; `step` moves the cursor on.
    pub(super) fn commit_edit(&mut self, ctx: &egui::Context, step: Option<(i64, i64)>) {
        let Some(doc) = &mut self.doc else { return };
        let idx = doc.active;
        let Some(Some(v)) = doc.sheets.get_mut(idx) else {
            return;
        };
        let Some(e) = v.grid.edit.take() else { return };
        ctx.memory_mut(|m| {
            m.surrender_focus(grid::edit_id());
            m.surrender_focus(grid::bar_id());
        });
        if let Some((dr, dc)) = step {
            let g = &mut v.grid;
            g.selection = Selection::single(e.pos);
            let rows = v.sheet.rows.max(e.pos.row + 2);
            let cols = v.sheet.cols.max(e.pos.col + 2);
            g.selection.move_cursor(dr, dc, false, rows, cols);
            g.scroll_to = Some(g.selection.cursor);
        }
        if e.text != e.original {
            self.ensure_fonts_for_text(ctx, &e.text);
            self.queue(
                ctx,
                Op::Input {
                    sheet: idx,
                    pos: e.pos,
                    text: e.text,
                },
            );
        }
    }

    pub(super) fn cancel_edit(&mut self, ctx: &egui::Context) {
        if let Some(v) = self.active_view() {
            v.grid.edit = None;
        }
        ctx.memory_mut(|m| {
            m.surrender_focus(grid::edit_id());
            m.surrender_focus(grid::bar_id());
        });
    }

    pub(super) fn editing_cell(&mut self) -> bool {
        self.active_view().is_some_and(|v| v.grid.edit.is_some())
    }

    /// Ctrl+V: pastes cells copied here with formulas and formatting, anything else as
    /// tab-separated text, at the selection.
    pub(super) fn paste(&mut self, ctx: &egui::Context, text: String) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        let Some(Some(v)) = doc.sheets.get(sheet) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let sel = v.grid.selection;
        let op = match &doc.copied {
            Some(c) if c.matches(&text) && c.sheet < doc.sheets.len() => Op::PasteCopied {
                from_sheet: c.sheet,
                from: c.sel,
                sheet,
                sel,
            },
            _ => {
                self.ensure_fonts_for_text(ctx, &text);
                Op::Paste { sheet, sel, text }
            }
        };
        self.queue(ctx, op);
    }

    /// Inserts as many rows or columns as are selected, before or after the selection,
    /// or deletes the selected ones.
    pub(super) fn lines(&mut self, ctx: &egui::Context, lines: Lines, insert: bool, after: bool) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        let Some(Some(v)) = doc.sheets.get(sheet) else {
            return;
        };
        let (tl, br) = v.grid.selection.bounds();
        let (first, last) = match lines {
            Lines::Rows => (tl.row, br.row),
            Lines::Cols => (tl.col, br.col),
        };
        let at = if insert && after { last + 1 } else { first };
        let op = Op::Lines {
            sheet,
            lines,
            insert,
            at,
            count: last - first + 1,
        };
        self.queue(ctx, op);
    }

    /// Ctrl+D / Ctrl+R: copies the first row or column of the selection over the rest.
    pub(super) fn fill_copy(&mut self, ctx: &egui::Context, lines: Lines) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        let Some(Some(v)) = doc.sheets.get(sheet) else {
            return;
        };
        let sel = v.grid.selection;
        self.queue(ctx, Op::FillCopy { sheet, sel, lines });
    }

    /// The fill handle was let go over another cell.
    pub(super) fn fill(&mut self, ctx: &egui::Context, src: Selection, fill: Fill) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        self.queue(ctx, Op::Fill { sheet, src, fill });
    }

    /// Sorts the selection (or the block around the cursor) by the cursor's column.
    pub(super) fn sort(&mut self, ctx: &egui::Context, descending: bool) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        let Some(Some(v)) = doc.sheets.get(sheet) else {
            return;
        };
        let range = v.sheet.sort_range(&v.grid.selection);
        let op = Op::Sort {
            sheet,
            range,
            keys: vec![SortKey {
                col: range.key,
                descending,
            }],
            case_sensitive: false,
        };
        self.queue(ctx, op);
    }

    pub(super) fn sort_multi(
        &mut self,
        ctx: &egui::Context,
        range: SortRange,
        keys: Vec<SortKey>,
        case_sensitive: bool,
    ) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        let op = Op::Sort {
            sheet,
            range,
            keys,
            case_sensitive,
        };
        self.queue(ctx, op);
    }

    /// Delete: empties the selected cells.
    pub(super) fn clear_selection(&mut self, ctx: &egui::Context) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        let Some(Some(v)) = doc.sheets.get(sheet) else {
            return;
        };
        let sel = v.grid.selection;
        self.queue(ctx, Op::Clear { sheet, sel });
    }

    pub(super) fn undo(&mut self, ctx: &egui::Context, redo: bool) {
        // Nothing was edited yet: nothing to undo, and no reason to build the model.
        if self
            .doc
            .as_ref()
            .is_some_and(|d| matches!(d.engine, Engine::Idle))
        {
            return;
        }
        self.queue(ctx, if redo { Op::Redo } else { Op::Undo });
    }

    // ---- formatting --------------------------------------------------------

    pub(super) fn style(&mut self, ctx: &egui::Context, change: StyleChange) {
        let Some(doc) = &self.doc else { return };
        let sheet = doc.active;
        let Some(Some(v)) = doc.sheets.get(sheet) else {
            return;
        };
        let sel = v.grid.selection;
        self.queue(ctx, Op::Style { sheet, sel, change });
    }

    /// Ctrl+B / Ctrl+I: the opposite of what the cursor cell has.
    pub(super) fn toggle(&mut self, ctx: &egui::Context, italic: bool) {
        let Some(v) = self.active_view() else { return };
        let cur = v.grid.selection.cursor;
        let st = v.sheet.style(cur.row, cur.col);
        let change = if italic {
            StyleChange::Italic(!st.italic)
        } else {
            StyleChange::Bold(!st.bold)
        };
        self.style(ctx, change);
    }

    /// Style of the cursor cell, for the toggles in the toolbar and menus.
    pub(super) fn cursor_style(&mut self) -> ferrosheet_core::CellStyle {
        self.active_view()
            .map(|v| {
                let cur = v.grid.selection.cursor;
                v.sheet.style(cur.row, cur.col)
            })
            .unwrap_or_default()
    }

    /// Toolbar under the menu: save and the most used formatting.
    pub(super) fn format_bar(&mut self, ui: &mut egui::Ui) {
        if self.active_view().is_none() {
            return;
        }
        let st = self.cursor_style();
        let mut change = None;
        ui.horizontal(|ui| {
            let save = ui
                .add_enabled(self.dirty(), egui::Button::new(text::save()))
                .on_hover_text(text::save_hint());
            if save.clicked() {
                self.save(ui.ctx(), None);
            }
            ui.separator();
            let bold = egui::RichText::new(text::bold()).strong();
            if ui
                .selectable_label(st.bold, bold)
                .on_hover_text(text::bold_hint())
                .clicked()
            {
                change = Some(StyleChange::Bold(!st.bold));
            }
            let italic = egui::RichText::new(text::italic()).italics();
            if ui
                .selectable_label(st.italic, italic)
                .on_hover_text(text::italic_hint())
                .clicked()
            {
                change = Some(StyleChange::Italic(!st.italic));
            }
            let cur_pt = st.size.map_or(11, |s| (s + 5) / 10);
            ui.menu_button(format!("{cur_pt}"), |ui| {
                for pt in FONT_SIZES {
                    if ui.selectable_label(cur_pt == pt, format!("{pt}")).clicked() {
                        change = Some(StyleChange::FontSize(pt));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(text::font_size());
            if font_size_step_button(ui, true, text::font_size_inc()).clicked() {
                let next = FONT_SIZES
                    .iter()
                    .copied()
                    .find(|&s| s > cur_pt)
                    .unwrap_or(*FONT_SIZES.last().unwrap());
                change = Some(StyleChange::FontSize(next));
            }
            if font_size_step_button(ui, false, text::font_size_dec()).clicked() {
                let prev = FONT_SIZES
                    .iter()
                    .rev()
                    .copied()
                    .find(|&s| s < cur_pt)
                    .unwrap_or(FONT_SIZES[0]);
                change = Some(StyleChange::FontSize(prev));
            }
            ui.separator();
            for (align, hint) in [
                (HAlign::Left, text::align_left()),
                (HAlign::Center, text::align_center()),
                (HAlign::Right, text::align_right()),
            ] {
                let active = st.align == Some(align);
                if align_icon_button(ui, align, active, hint).clicked() {
                    change = Some(StyleChange::Align(if active { None } else { Some(align) }));
                }
            }
            ui.separator();
            if let Some(c) = colour_and_number_menus(ui) {
                change = Some(c);
            }
            ui.separator();
            let editing = self.active_view().is_some_and(|v| v.grid.edit.is_some());
            if ui
                .add_enabled(!editing, egui::Button::new(text::autosum()))
                .on_hover_text(text::autosum_hint())
                .clicked()
            {
                self.autosum();
            }
            let status = self.doc.as_ref().is_some_and(|d| {
                matches!(d.engine, Engine::WaitingForSheets | Engine::Building(_))
            });
            if status {
                ui.spinner();
                ui.weak(text::preparing_edit());
            }
        });
        if let Some(c) = change {
            self.style(&ui.ctx().clone(), c);
        }
    }
}

/// Text colour, fill colour and number format as menus (toolbar, Format menu and the
/// right-click menu share them).
pub(super) fn colour_and_number_menus(ui: &mut egui::Ui) -> Option<StyleChange> {
    let mut change = None;
    ui.menu_button(text::text_color(), |ui| {
        if let Some(c) = swatches(ui) {
            change = Some(StyleChange::Color(c));
        }
    });
    ui.menu_button(text::fill_color(), |ui| {
        if let Some(c) = swatches(ui) {
            change = Some(StyleChange::Fill(c));
        }
    });
    ui.menu_button(text::number_format(), |ui| {
        for f in NumberFormat::ALL {
            if ui.button(text::number_format_name(f)).clicked() {
                change = Some(StyleChange::Number(f));
            }
        }
    });
    change
}

/// A row of colour buttons plus "None"; returns the picked colour.
fn swatches(ui: &mut egui::Ui) -> Option<Option<[u8; 3]>> {
    let mut picked = None;
    if ui.button(text::no_color()).clicked() {
        picked = Some(None);
    }
    ui.horizontal(|ui| {
        for c in COLORS {
            let [r, g, b] = c;
            let swatch = egui::Button::new("")
                .fill(Color32::from_rgb(r, g, b))
                .min_size(egui::vec2(18.0, 18.0));
            if ui.add(swatch).clicked() {
                picked = Some(Some(c));
            }
        }
    });
    picked
}

/// Excel-style A▲ / A▼ button to step the font size up or down.
fn font_size_step_button(ui: &mut egui::Ui, increase: bool, hint: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 20.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    if ui.is_rect_visible(rect) {
        let vis = ui.style().interact(&resp);
        if resp.hovered() || resp.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(rect, vis.corner_radius, vis.bg_fill);
        }
        let fg = vis.text_color();
        let font_px = if increase { 14.0 } else { 11.0 };
        ui.painter().text(
            egui::pos2(rect.left() + 8.5, rect.center().y + 1.0),
            egui::Align2::CENTER_CENTER,
            "A",
            egui::FontId::proportional(font_px),
            fg,
        );
        // Small up/down chevron-triangle in the top-right corner, matching Excel's A▲ / A▼.
        let cx = rect.right() - 5.5;
        let cy = rect.top() + 6.0;
        let pts = if increase {
            vec![
                egui::pos2(cx, cy - 2.5),
                egui::pos2(cx - 3.0, cy + 2.0),
                egui::pos2(cx + 3.0, cy + 2.0),
            ]
        } else {
            vec![
                egui::pos2(cx - 3.0, cy - 2.0),
                egui::pos2(cx + 3.0, cy - 2.0),
                egui::pos2(cx, cy + 2.5),
            ]
        };
        ui.painter()
            .add(egui::Shape::convex_polygon(pts, fg, egui::Stroke::NONE));
    }
    resp.on_hover_text(hint)
}

/// Excel-style 4-line alignment icon button (left, center, right).
fn align_icon_button(ui: &mut egui::Ui, align: HAlign, active: bool, hint: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 20.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    if ui.is_rect_visible(rect) {
        let vis = ui.style().interact_selectable(&resp, active);
        if active || resp.hovered() || resp.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(rect, vis.corner_radius, vis.bg_fill);
        }
        let stroke = egui::Stroke::new(1.4, vis.text_color());
        let left = rect.left() + 4.0;
        let right = rect.right() - 4.0;
        let full = right - left;
        for (i, frac) in [1.0_f32, 0.65, 1.0, 0.65].iter().enumerate() {
            let y = rect.top() + 5.0 + i as f32 * 3.3;
            let w = full * frac;
            let (x0, x1) = match align {
                HAlign::Left => (left, left + w),
                HAlign::Center => {
                    let pad = (full - w) * 0.5;
                    (left + pad, right - pad)
                }
                HAlign::Right => (right - w, right),
            };
            ui.painter()
                .line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], stroke);
        }
    }
    resp.on_hover_text(hint)
}

/// Writes a text file the way it was read, through a temporary file next to it.
fn write_text(
    path: &Path,
    sheet: &Sheet,
    format: ferrosheet_core::TextFormat,
) -> Result<(), String> {
    let bytes = write_csv(sheet, format)?;
    let tmp = path.with_extension("ferrosheet-tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}
