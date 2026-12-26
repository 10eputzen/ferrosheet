//! Application state and the frame-by-frame UI.

mod editing;
mod export;
mod palette;
mod preferences;

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, Event, Key, Modifiers, ViewportCommand};
use ferrosheet_core::{
    AutoFilter, CellPos, CellStyle, CellValue, CopyFormat, EXTENSIONS, FontBytes, FontChain,
    HAlign, Lines, Loss, PRIMARY_FONT_NAME, Query, Selection, Sheet, SortKey, SortRange,
    StyleChange, Summary, TextFormat, column_name, copy_text_visible, find_all, is_name,
    parse_reference, ref_text, resolve_name,
};

use editing::{After, Copied, Engine, Op};
use export::PdfJob;

use crate::grid::{self, Fit, GridOut, GridState};
use crate::loader::{LoadMsg, Loader};
use crate::recent::Recent;
use crate::settings::{self, Settings};
use crate::text;
use crate::update;

/// Above this many cells the search runs on Enter instead of while typing.
const LIVE_SEARCH_MAX_CELLS: u64 = 200_000;
const STATUS_SECS: f64 = 2.0;
const ZOOM_STEPS: [f32; 13] = [
    0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];

/// Something the user asked for through a menu, a button or the sheet tabs.
enum Cmd {
    New,
    Open,
    OpenRecent(PathBuf),
    Save,
    SaveAs,
    ExportPdf,
    Print,
    Exit,
    Undo,
    Redo,
    Cut,
    Copy(CopyFormat),
    /// Asks the system for the clipboard; it arrives as a paste event.
    Paste,
    Clear,
    FillDown,
    FillRight,
    /// Sort the selection by the cursor's column (`true`: descending).
    Sort(bool),
    /// Open the multi-column sort dialog.
    SortDialog,
    /// Turn AutoFilter on or off for the current sheet.
    ToggleFilter,
    /// Keep this many (rows, columns) in view while scrolling; `None`: rows above and
    /// columns left of the cursor.
    Freeze(Option<(u32, u32)>),
    /// Insert rows (below: after the selection) or columns (right: after it).
    InsertRows(bool),
    InsertCols(bool),
    DeleteRows,
    DeleteCols,
    Find,
    /// Find with the replace row.
    Replace,
    /// Focus the name box (Ctrl+G).
    GoTo,
    Bold,
    Italic,
    Style(StyleChange),
    Zoom(f32),
    SelectCols,
    SelectRows,
    FitCols,
    FitRows,
    Switch(usize),
    NewSheet,
    Rename(usize, String),
    DeleteSheet(usize),
    About,
    /// Open the settings dialog.
    Settings,
    /// Open the command palette.
    Palette,
    /// Make ferrosheet the app for spreadsheets (on Windows: "Open with" and the settings).
    #[cfg(any(windows, target_os = "linux"))]
    Register,
}

struct SheetView {
    sheet: Arc<Sheet>,
    formulas: HashMap<(u32, u32), String>,
    /// The loader has sent the formulas (the editing model is built from both).
    formulas_loaded: bool,
    grid: GridState,
    /// Status bar figures of the selection they were computed for; cleared when cells change.
    summary: Option<(Selection, Summary)>,
    /// Active AutoFilter on this sheet, if any.
    filter: Option<AutoFilter>,
}

impl SheetView {
    fn new(sheet: Arc<Sheet>) -> SheetView {
        SheetView {
            sheet,
            formulas: HashMap::new(),
            formulas_loaded: false,
            grid: GridState::default(),
            summary: None,
            filter: None,
        }
    }

    pub(super) fn sync_filter_hidden(&mut self) {
        let hidden = self
            .filter
            .as_ref()
            .map(|f| f.hidden_rows(&self.sheet))
            .unwrap_or_default();
        self.grid.row_heights.set_hidden(hidden);
    }

    /// Sum, average and count of the selection, computed once per selection.
    fn summary(&mut self) -> Summary {
        let sel = self.grid.selection;
        match self.summary {
            Some((s, sum)) if s == sel => sum,
            _ => {
                let sum = self
                    .sheet
                    .summary_visible(&sel, self.grid.row_heights.hidden());
                self.summary = Some((sel, sum));
                sum
            }
        }
    }
}

struct Doc {
    path: PathBuf,
    loader: Loader,
    names: Vec<String>,
    sheets: Vec<Option<SheetView>>,
    /// Per sheet: its index in the file (for the loader); `None` for a sheet added here.
    source: Vec<Option<usize>>,
    /// Per sheet: the model's sheet id, once the model is built.
    ids: Vec<u32>,
    active: usize,
    /// How a text file was written; `None` for workbooks.
    text_format: Option<TextFormat>,
    engine: Engine,
    /// Changes waiting for the model.
    pending: VecDeque<Op>,
    /// Changed since opened or saved.
    dirty: bool,
    /// What the file already lost by saving, after a warning or into a copy.
    accepted: Vec<Loss>,
    /// Sizes of deleted rows/columns, one entry per deletion on the undo stack (newest last).
    removed: Vec<grid::Removed>,
    /// The cells last copied here, to paste them with formulas and formatting.
    copied: Option<Copied>,
    /// Defined names (name and formula), for the name box.
    defined: Vec<(String, String)>,
    /// Frozen (rows, columns) the file stores, by the loader's sheet index.
    frozen: Vec<(u32, u32)>,
}

impl Doc {
    /// Position of the sheet the loader calls `loader_idx` (sheets may have moved).
    fn position(&self, loader_idx: usize) -> Option<usize> {
        self.source.iter().position(|s| *s == Some(loader_idx))
    }

    fn request(&self, pos: usize) {
        if let Some(Some(i)) = self.source.get(pos) {
            self.loader.request_sheet(*i);
        }
    }

    fn request_missing(&self) {
        (0..self.sheets.len())
            .filter(|&i| self.sheets[i].is_none())
            .for_each(|i| self.request(i));
    }
}

#[derive(Default)]
struct Search {
    open: bool,
    focus: bool,
    query: String,
    all_sheets: bool,
    /// Upper and lower case count.
    case: bool,
    /// The query is a regular expression.
    regex: bool,
    /// The replace row is shown.
    replace_open: bool,
    replace: String,
    /// A single replace was applied: show the next hit once the search ran again.
    after_replace: bool,
    /// Why the regular expression is invalid.
    error: Option<String>,
    /// Sorted by (sheet, row, col).
    hits: Vec<(usize, CellPos)>,
    current: Option<usize>,
    dirty: bool,
}

impl Search {
    /// The query as typed, with the case and regex options.
    fn query(&self) -> Result<Query, String> {
        if self.regex {
            Query::regex_case(&self.query, self.case)
        } else {
            Ok(Query::text_case(&self.query, self.case))
        }
    }

    /// Sheets a search or replace covers.
    fn sheets(&self, doc: &Doc) -> Vec<usize> {
        if self.all_sheets {
            (0..doc.names.len()).collect()
        } else {
            vec![doc.active]
        }
    }
}

enum ManualCheck {
    Checking,
    Current,
    Failed(String),
}

#[derive(Default)]
enum Update {
    #[default]
    None,
    /// Checking GitHub and downloading in the background.
    Downloading(Receiver<update::Found>),
    /// Downloaded; a restart swaps it in.
    Ready(String),
    /// The new version is being started; this window closes once it runs.
    Restarting(Receiver<Result<(), String>>),
}

struct SortDialog {
    area: Selection,
    header: bool,
    case_sensitive: bool,
    levels: Vec<SortKey>,
}

struct FilterPopup {
    col: u32,
    anchor: egui::Pos2,
    search: String,
    selected: BTreeSet<String>,
    all_values: Vec<(String, usize)>,
    /// Skip outside-click dismissal on the frame the button itself was clicked.
    just_opened: bool,
}

#[derive(Default)]
pub struct App {
    doc: Option<Doc>,
    error: Option<String>,
    /// Heading of the error dialog when it is not about loading a file.
    error_title: Option<&'static str>,
    search: Search,
    status: Option<(String, f64)>,
    /// A PDF being written for export or printing.
    pdf: Option<PdfJob>,
    /// Private folder for print PDFs: created on the first print, removed at exit.
    print_dir: Option<export::PrintDir>,
    update: Update,
    /// The About dialog is open.
    about: bool,
    settings: Settings,
    /// The settings dialog is open.
    settings_open: bool,
    /// Result of a check the user asked for in the About dialog.
    manual_check: Option<ManualCheck>,
    /// Sheet to show once the file is open (after an update restart).
    restore_sheet: Option<usize>,
    /// Asking whether to save before this happens.
    confirm: Option<After>,
    /// Unsaved changes were saved or discarded; the window may close.
    allow_close: bool,
    /// Window title last sent.
    title: String,
    recent: Recent,
    /// Grid zoom, 1.0 = 100 % (0 = not set yet).
    zoom: f32,
    /// Sheet tab being renamed: index, text, focus it next frame.
    rename: Option<(usize, String, bool)>,
    /// Asking whether to delete this sheet.
    confirm_delete: Option<usize>,
    /// Warning before overwriting an .xlsx: what would be lost, and what to do after saving.
    lossy: Option<(Vec<Loss>, Option<After>)>,
    /// Text of the name box while it has the focus.
    name_box: String,
    /// Focus the name box next frame.
    name_focus: bool,
    /// Selection to show once the sheet Go to switched to has loaded.
    goto: Option<Selection>,
    /// The command palette, while open.
    palette: Option<palette::Palette>,
    /// The multi-column sort dialog, while open.
    sort_dialog: Option<SortDialog>,
    /// The AutoFilter column dropdown, while open.
    filter_popup: Option<FilterPopup>,
    /// Shared font fallback chain (embedded + lazily loaded system fonts).
    fonts: FontChain,
}

/// Installs the fallback fonts from `chain` into `ctx` right after the primary font,
/// keeping egui's default emoji fonts at the end of each family.
fn install_fonts(ctx: &egui::Context, chain: &FontChain) {
    let mut defs = egui::FontDefinitions::default();
    let names: Vec<String> = chain
        .fallback_faces()
        .iter()
        .map(|face| {
            let mut data = match &face.data {
                FontBytes::Static(b) => egui::FontData::from_static(b),
                FontBytes::Owned(b) => egui::FontData::from_owned(b.as_ref().clone()),
            };
            data.index = face.index;
            defs.font_data.insert(face.name.clone(), Arc::new(data));
            face.name.clone()
        })
        .collect();
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        if let Some(list) = defs.families.get_mut(&family) {
            let pos = list
                .iter()
                .position(|n| n == PRIMARY_FONT_NAME)
                .map_or(list.len(), |i| i + 1);
            list.splice(pos..pos, names.iter().cloned());
        }
    }
    ctx.set_fonts(defs);
}

/// Scroll bars that are always visible, wide enough to hit and never shrink to a sliver
/// on long sheets (egui's default fades them out and thins them when idle).
pub(crate) fn scroll_style() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        bar_width: 10.0,
        handle_min_length: 32.0,
        bar_inner_margin: 1.0,
        dormant_background_opacity: 0.08,
        active_background_opacity: 0.4,
        interact_background_opacity: 0.7,
        dormant_handle_opacity: 0.55,
        active_handle_opacity: 0.8,
        interact_handle_opacity: 1.0,
        ..egui::style::ScrollStyle::solid()
    }
}

impl App {
    /// Shows sheet `idx` once the file is open.
    pub fn restore_sheet(&mut self, idx: usize) {
        self.restore_sheet = Some(idx);
    }

    pub(super) fn ensure_fonts_for_text(&mut self, ctx: &egui::Context, text: &str) {
        if self.fonts.extend_for_text(text) {
            install_fonts(ctx, &self.fonts);
        }
    }

    pub fn new(ctx: &egui::Context, path: Option<PathBuf>) -> Self {
        let mut app = App {
            recent: Recent::load(),
            settings: Settings::load(),
            ..App::default()
        };
        // Ctrl+Plus/Minus zoom the grid, not the whole window.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.all_styles_mut(|s| s.spacing.scroll = scroll_style());
        install_fonts(ctx, &app.fonts);
        if app.settings.check_due(settings::now())
            && let Some(rx) = update::check(ctx.clone(), app.settings.beta)
        {
            app.update = Update::Downloading(rx);
        }
        if let Some(p) = path {
            app.open(ctx, p);
        }
        #[cfg(feature = "screenshot")]
        app.prepare_screenshot(ctx);
        app
    }

    /// Screenshot builds wait for the first sheet and show a typical state
    /// (range selection, optional search from `FERROSHEET_SEARCH`).
    #[cfg(feature = "screenshot")]
    fn prepare_screenshot(&mut self, ctx: &egui::Context) {
        match std::env::var("FERROSHEET_THEME").as_deref() {
            Ok("light") => ctx.set_theme(egui::Theme::Light),
            Ok("dark") => ctx.set_theme(egui::Theme::Dark),
            _ => {}
        }
        let start = std::time::Instant::now();
        while self.active_view().is_none() && start.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.receive(ctx);
        }
        if let Some(v) = self.active_view() {
            v.grid.selection = Selection {
                anchor: CellPos::new(2, 1),
                cursor: CellPos::new(5, 3),
            };
        }
        // `FERROSHEET_FILTER=H:WAHR`: AutoFilter on the table at A1, column H showing only
        // that value.
        if let Ok(spec) = std::env::var("FERROSHEET_FILTER")
            && let Some(v) = self.active_view()
        {
            let sheet = Arc::clone(&v.sheet);
            let mut f = AutoFilter::from_selection(&sheet, &Selection::single(CellPos::new(0, 0)));
            if let Some((col, value)) = spec.split_once(':')
                && let Some((_, pos, _)) = parse_reference(&format!("{col}1"))
            {
                f.set_column(&sheet, pos.col, BTreeSet::from([value.to_owned()]));
            }
            v.filter = Some(f);
            v.sync_filter_hidden();
            // Keep the selection on visible rows only.
            v.grid.selection.cursor = CellPos::new(3, 3);
        }
        if let Ok(q) = std::env::var("FERROSHEET_SEARCH") {
            self.search.open = true;
            self.search.query = q;
            self.run_search();
        }
    }

    /// Creates a new empty workbook: in this window from the start screen, or in a new
    /// window when a document is already open (like Excel).
    fn request_new(&mut self, ctx: &egui::Context) {
        if self.doc.is_none() {
            self.new_doc(ctx);
            return;
        }
        let spawned = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).arg("--new").spawn());
        if let Err(e) = spawned {
            self.error = Some(e.to_string());
            self.error_title = Some(text::edit_failed());
        }
    }

    pub(super) fn new_doc(&mut self, ctx: &egui::Context) {
        let sheet_name = text::default_sheet().to_owned();
        let session = match ferrosheet_core::EditSession::new_empty(&sheet_name, text::locale()) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(e);
                self.error_title = Some(text::edit_failed());
                return;
            }
        };
        let names = session.sheet_names();
        let ids = session.sheet_ids();
        let mut view = SheetView::new(Arc::new(Sheet::empty(sheet_name)));
        view.formulas_loaded = true;
        self.doc = Some(Doc {
            path: PathBuf::new(),
            loader: Loader::empty(),
            names,
            sheets: vec![Some(view)],
            source: vec![None],
            ids,
            active: 0,
            text_format: None,
            engine: Engine::Ready(Box::new(session)),
            pending: VecDeque::new(),
            accepted: Vec::new(),
            removed: Vec::new(),
            dirty: false,
            copied: None,
            defined: Vec::new(),
            frozen: Vec::new(),
        });
        self.update_title(ctx);
        self.search.hits.clear();
        self.search.current = None;
        self.search.dirty = true;
    }

    /// Opens `path`, asking first when the open file has unsaved changes.
    fn request_open(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.dirty() {
            self.confirm = Some(After::Open(path));
        } else {
            self.open(ctx, path);
        }
    }

    fn open(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.doc = Some(Doc {
            path: path.clone(),
            loader: Loader::open(path, ctx.clone()),
            names: Vec::new(),
            sheets: Vec::new(),
            source: Vec::new(),
            ids: Vec::new(),
            active: 0,
            text_format: None,
            engine: Engine::Idle,
            pending: VecDeque::new(),
            accepted: Vec::new(),
            removed: Vec::new(),
            dirty: false,
            copied: None,
            defined: Vec::new(),
            frozen: Vec::new(),
        });
        self.update_title(ctx);
        self.search.hits.clear();
        self.search.current = None;
        self.search.dirty = true;
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        if let Some(p) = rfd::FileDialog::new()
            .add_filter(text::file_filter(), EXTENSIONS)
            .pick_file()
        {
            self.request_open(ctx, p);
        }
    }

    /// "• name – ferrosheet", the dot for unsaved changes.
    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match &self.doc {
            None => text::APP.to_owned(),
            Some(d) => {
                let name = if d.path.as_os_str().is_empty() {
                    text::untitled().to_owned()
                } else {
                    d.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                };
                let dot = if d.dirty { "• " } else { "" };
                format!("{dot}{name} – {}", text::APP)
            }
        };
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        let Some(doc) = &mut self.doc else { return };
        for msg in doc.loader.poll() {
            match msg {
                LoadMsg::Opened {
                    names,
                    text_format,
                    defined,
                    frozen,
                } => {
                    doc.defined = defined;
                    doc.frozen = frozen;
                    doc.sheets = names.iter().map(|_| None).collect();
                    doc.source = (0..names.len()).map(Some).collect();
                    doc.names = names;
                    doc.text_format = text_format;
                    if self
                        .fonts
                        .extend_for_chars(doc.names.iter().flat_map(|n| n.chars()))
                    {
                        install_fonts(ctx, &self.fonts);
                    }
                    self.recent.push(&doc.path);
                    if let Some(i) = self.restore_sheet.take()
                        && i < doc.names.len()
                    {
                        doc.active = i;
                        doc.loader.request_sheet(i);
                    }
                }
                LoadMsg::Sheet { idx, sheet } => {
                    let frozen = doc.frozen.get(idx).copied().unwrap_or_default();
                    // deleted meanwhile
                    let Some(idx) = doc.position(idx) else {
                        continue;
                    };
                    // A big sheet arrives twice: first a preview of its top rows, then
                    // in full. Keep the view (selection, scroll, widths) when it grows.
                    let v = match &mut doc.sheets[idx] {
                        Some(v) => {
                            v.grid.apply_layout(&sheet);
                            v.sheet = sheet;
                            v.summary = None;
                            v
                        }
                        slot => {
                            let mut v = SheetView::new(sheet);
                            v.grid.apply_layout(&v.sheet);
                            v.grid.frozen = frozen;
                            slot.insert(v)
                        }
                    };
                    // The file's filter arrives with the full sheet (not the preview).
                    if v.filter.is_none()
                        && let Some(f) = v.sheet.file_filter()
                    {
                        v.filter = Some(f.clone());
                        v.sync_filter_hidden();
                    }
                    // edits made while the full sheet was still loading
                    editing::refresh_sheet(doc, idx);
                    if let Some(v) = &doc.sheets[idx]
                        && self.fonts.extend_for_sheet(&v.sheet)
                    {
                        install_fonts(ctx, &self.fonts);
                    }
                    self.search.dirty = true;
                }
                LoadMsg::Formulas { idx, map } => {
                    let Some(idx) = doc.position(idx) else {
                        continue;
                    };
                    if let Some(v) = &mut doc.sheets[idx] {
                        v.formulas = map;
                        v.formulas_loaded = true;
                    }
                    editing::refresh_sheet(doc, idx);
                }
                // A sheet that failed shows as empty; the dialog says why.
                LoadMsg::Error {
                    sheet: Some(idx),
                    msg,
                } => {
                    let Some(idx) = doc.position(idx) else {
                        continue;
                    };
                    let mut v = SheetView::new(Arc::new(Sheet::empty(doc.names[idx].clone())));
                    v.formulas_loaded = true;
                    doc.sheets[idx] = Some(v);
                    self.error = Some(msg);
                }
                // The file could not be opened at all: back to the start screen.
                LoadMsg::Error { sheet: None, msg } => {
                    self.doc = None;
                    self.error = Some(msg);
                    self.update_title(ctx);
                    return;
                }
            }
        }
    }

    fn switch_sheet(&mut self, idx: usize) {
        let Some(doc) = &mut self.doc else { return };
        if idx >= doc.names.len() {
            return;
        }
        doc.active = idx;
        if doc.sheets[idx].is_none() {
            doc.request(idx);
        }
    }

    fn zoom(&self) -> f32 {
        if self.zoom > 0.0 { self.zoom } else { 1.0 }
    }

    fn set_zoom(&mut self, z: f32) {
        self.zoom = (z.clamp(grid::MIN_ZOOM, grid::MAX_ZOOM) * 100.0).round() / 100.0;
    }

    /// The next zoom step up or down from the current zoom.
    fn zoom_step(&self, up: bool) -> f32 {
        let z = self.zoom();
        if up {
            ZOOM_STEPS.into_iter().find(|&s| s > z + 0.001)
        } else {
            ZOOM_STEPS.into_iter().rev().find(|&s| s < z - 0.001)
        }
        .unwrap_or(z)
    }

    fn run(&mut self, ctx: &egui::Context, cmd: Cmd) {
        match cmd {
            Cmd::New => self.request_new(ctx),
            Cmd::Open => self.open_dialog(ctx),
            Cmd::OpenRecent(p) => self.request_open(ctx, p),
            Cmd::Save => self.save(ctx, None),
            Cmd::SaveAs => self.save_as(ctx, None),
            Cmd::ExportPdf => self.export_pdf_dialog(ctx),
            Cmd::Print => self.print(ctx),
            Cmd::Exit => ctx.send_viewport_cmd(ViewportCommand::Close),
            Cmd::Undo => self.undo(ctx, false),
            Cmd::Redo => self.undo(ctx, true),
            Cmd::Cut => {
                self.copy(ctx, CopyFormat::Display);
                // The cells are emptied right away, so a cut pastes as text.
                if let Some(doc) = &mut self.doc {
                    doc.copied = None;
                }
                self.clear_selection(ctx);
            }
            Cmd::Copy(f) => self.copy(ctx, f),
            Cmd::Paste => ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Cmd::Clear => self.clear_selection(ctx),
            Cmd::FillDown => self.fill_copy(ctx, Lines::Rows),
            Cmd::FillRight => self.fill_copy(ctx, Lines::Cols),
            Cmd::Sort(descending) => self.sort(ctx, descending),
            Cmd::SortDialog => self.open_sort_dialog(),
            Cmd::ToggleFilter => self.toggle_filter(),
            Cmd::Freeze(f) => {
                if let Some(v) = self.active_view() {
                    let cur = v.grid.selection.cursor;
                    v.grid.frozen = f.unwrap_or((cur.row, cur.col));
                }
            }
            Cmd::InsertRows(below) => self.lines(ctx, Lines::Rows, true, below),
            Cmd::InsertCols(right) => self.lines(ctx, Lines::Cols, true, right),
            Cmd::DeleteRows => self.lines(ctx, Lines::Rows, false, false),
            Cmd::DeleteCols => self.lines(ctx, Lines::Cols, false, false),
            Cmd::Find => {
                self.search.open = true;
                self.search.focus = true;
                self.search.replace_open = false;
            }
            Cmd::Replace => {
                self.search.open = true;
                self.search.focus = true;
                self.search.replace_open = true;
            }
            Cmd::GoTo => self.name_focus = true,
            Cmd::Bold => self.toggle(ctx, false),
            Cmd::Italic => self.toggle(ctx, true),
            Cmd::Style(c) => self.style(ctx, c),
            Cmd::Zoom(z) => self.set_zoom(z),
            Cmd::About => self.about = true,
            Cmd::Settings => self.settings_open = true,
            Cmd::Palette => self.palette = Some(palette::Palette::new()),
            #[cfg(any(windows, target_os = "linux"))]
            Cmd::Register => crate::register::run(crate::register::Action::Register),
            Cmd::SelectCols | Cmd::SelectRows | Cmd::FitCols | Cmd::FitRows => {
                self.whole_lines(&cmd)
            }
            Cmd::Switch(i) => self.switch_sheet(i),
            Cmd::NewSheet => self.queue(ctx, Op::AddSheet),
            Cmd::Rename(sheet, name) => self.queue(ctx, Op::RenameSheet { sheet, name }),
            Cmd::DeleteSheet(sheet) => self.queue(ctx, Op::DeleteSheet { sheet }),
        }
    }

    /// Selects or fits the columns or rows the selection touches.
    fn whole_lines(&mut self, cmd: &Cmd) {
        let Some(v) = self.active_view() else { return };
        let (tl, br) = v.grid.selection.bounds();
        let last_row = v.sheet.rows.max(br.row + 1) - 1;
        let last_col = v.sheet.cols.max(br.col + 1) - 1;
        let g = &mut v.grid;
        match cmd {
            Cmd::SelectCols => {
                g.selection = Selection {
                    anchor: CellPos::new(0, tl.col),
                    cursor: CellPos::new(last_row, br.col),
                }
            }
            Cmd::SelectRows => {
                g.selection = Selection {
                    anchor: CellPos::new(tl.row, 0),
                    cursor: CellPos::new(br.row, last_col),
                }
            }
            Cmd::FitCols => g.fit = Some(Fit::Cols(tl.col, br.col)),
            Cmd::FitRows => g.fit = Some(Fit::Rows(tl.row, br.row)),
            _ => {}
        }
    }

    fn active_view(&mut self) -> Option<&mut SheetView> {
        let doc = self.doc.as_mut()?;
        doc.sheets.get_mut(doc.active)?.as_mut()
    }

    fn copy(&mut self, ctx: &egui::Context, f: CopyFormat) {
        let Some(doc) = &mut self.doc else { return };
        let sheet = doc.active;
        let Some(Some(v)) = doc.sheets.get(sheet) else {
            return;
        };
        let sel = v.grid.selection;
        let hidden = v.grid.row_heights.hidden();
        let text = copy_text_visible(&v.sheet, &sel, f, hidden);
        let n = sel.cell_count();
        // Pasting copied cells takes the whole range; with filtered-out rows inside it,
        // only the visible text may be pasted, so the copy goes out as plain text.
        let (tl, br) = sel.bounds();
        let skips_rows = hidden.range(tl.row..=br.row).next().is_some();
        doc.copied = (!skips_rows).then(|| Copied {
            sheet,
            sel,
            text: text.clone(),
        });
        ctx.copy_text(text);
        self.status = Some((text::copied(n), ctx.input(|i| i.time)));
    }

    // ---- search ------------------------------------------------------------

    fn run_search(&mut self) {
        let s = &mut self.search;
        s.dirty = false;
        s.hits.clear();
        s.current = None;
        s.error = None;
        let Some(doc) = &self.doc else { return };
        if s.query.is_empty() {
            return;
        }
        let query = match s.query() {
            Ok(q) => q,
            Err(e) => {
                s.error = Some(e);
                return;
            }
        };
        for (idx, view) in doc.sheets.iter().enumerate() {
            if !s.all_sheets && idx != doc.active {
                continue;
            }
            if let Some(v) = view {
                s.hits
                    .extend(find_all(&v.sheet, &query).into_iter().map(|p| (idx, p)));
            }
        }
        // start at the first hit at or after the cursor
        let cursor = doc.sheets[doc.active]
            .as_ref()
            .map(|v| (doc.active, v.grid.selection.cursor));
        if !s.hits.is_empty() {
            s.current = Some(cursor.map_or(0, |c| {
                let i = s
                    .hits
                    .partition_point(|h| (h.0, h.1.row, h.1.col) < (c.0, c.1.row, c.1.col));
                if i == s.hits.len() { 0 } else { i }
            }));
        }
    }

    fn jump(&mut self, step: isize) {
        let n = self.search.hits.len();
        if n == 0 {
            return;
        }
        let cur = self
            .search
            .current
            .map_or(0, |c| (c as isize + step).rem_euclid(n as isize) as usize);
        self.search.current = Some(cur);
        self.reveal_current();
    }

    fn reveal_current(&mut self) {
        let Some((sheet, pos)) = self.search.current.map(|i| self.search.hits[i]) else {
            return;
        };
        self.switch_sheet(sheet);
        if let Some(v) = self.active_view() {
            v.grid.selection = Selection::single(pos);
            v.grid.scroll_to = Some(pos);
        }
    }

    /// After a single replace: on to the next hit, past the cell just replaced.
    fn next_after_replace(&mut self) {
        let cursor = self.doc.as_ref().and_then(|d| {
            let v = d.sheets.get(d.active)?.as_ref()?;
            Some((d.active, v.grid.selection.cursor))
        });
        let here = self.search.current.map(|i| self.search.hits[i]);
        if here.is_some() && here == cursor {
            self.jump(1);
        } else {
            self.reveal_current();
        }
    }

    fn large_sheet(&self) -> bool {
        let Some(doc) = &self.doc else { return false };
        doc.sheets
            .iter()
            .flatten()
            .map(|v| v.sheet.rows as u64 * v.sheet.cols as u64)
            .sum::<u64>()
            > LIVE_SEARCH_MAX_CELLS
    }

    fn search_bar(&mut self, ui: &mut egui::Ui) {
        let large = self.large_sheet();
        ui.horizontal(|ui| {
            let label = ui.label(text::search());
            let resp = ui
                .add(egui::TextEdit::singleline(&mut self.search.query).desired_width(240.0))
                .labelled_by(label.id);
            if std::mem::take(&mut self.search.focus) {
                resp.request_focus();
            }
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if resp.changed() && !large {
                self.search.dirty = true;
            }
            if ui
                .checkbox(&mut self.search.all_sheets, text::all_sheets())
                .changed()
            {
                self.search.dirty = true;
                if self.search.all_sheets
                    && let Some(doc) = &self.doc
                {
                    doc.request_missing();
                }
            }
            if ui
                .checkbox(&mut self.search.case, text::match_case())
                .changed()
            {
                self.search.dirty = true;
            }
            if ui
                .checkbox(&mut self.search.regex, text::regex())
                .on_hover_text(text::regex_hint())
                .changed()
            {
                self.search.dirty = true;
            }
            if self.search.dirty && (!large || enter) {
                self.run_search();
                self.reveal_current();
            } else if enter {
                let back = ui.input(|i| i.modifiers.shift);
                self.jump(if back { -1 } else { 1 });
            }
            if enter {
                self.search.focus = true; // keep typing / pressing Enter
            }
            let label = match (self.search.current, self.search.hits.len()) {
                _ if self.search.query.is_empty() => String::new(),
                _ if self.search.dirty && large => text::search_enter().into(),
                (_, 0) => text::no_hits().into(),
                (Some(c), n) => text::hit_counter(c + 1, n),
                (None, n) => text::hit_counter(0, n),
            };
            match &self.search.error {
                Some(e) if !self.search.dirty => {
                    ui.colored_label(ui.visuals().error_fg_color, text::invalid_regex())
                        .on_hover_text(e);
                }
                _ => {
                    ui.weak(label);
                }
            }
            if ui
                .small_button("<")
                .on_hover_text(text::prev_hit())
                .clicked()
            {
                self.jump(-1);
            }
            if ui
                .small_button(">")
                .on_hover_text(text::next_hit())
                .clicked()
            {
                self.jump(1);
            }
            if ui
                .small_button("×")
                .on_hover_text(text::close_search())
                .clicked()
            {
                self.search.open = false;
            }
        });
        if !self.search.replace_open {
            return;
        }
        let (mut one, mut all) = (false, false);
        ui.horizontal(|ui| {
            let label = ui.label(text::replace_with());
            let field = ui
                .add(egui::TextEdit::singleline(&mut self.search.replace).desired_width(240.0))
                .labelled_by(label.id);
            one = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            one |= ui
                .button(text::replace())
                .on_hover_text(text::replace_hint())
                .clicked();
            all = ui
                .button(text::replace_all())
                .on_hover_text(text::replace_hint())
                .clicked();
        });
        let ctx = ui.ctx().clone();
        if all {
            self.replace_all(&ctx);
        } else if one {
            self.replace_one(&ctx);
        }
    }

    /// "Replace all": every match in the searched sheets, one undo step.
    fn replace_all(&mut self, ctx: &egui::Context) {
        let Some(doc) = &self.doc else { return };
        let Ok(query) = self.search.query() else {
            return;
        };
        if self.search.query.is_empty() {
            return;
        }
        let sheets = self.search.sheets(doc);
        let with = self.search.replace.clone();
        self.queue(
            ctx,
            Op::Replace {
                sheets,
                cell: None,
                query,
                with,
            },
        );
    }

    /// "Replace": the current match, then on to the next one. Without a current match
    /// it only finds one, like Excel.
    fn replace_one(&mut self, ctx: &egui::Context) {
        if self.search.dirty {
            self.run_search();
            self.reveal_current();
            return;
        }
        let Some(hit) = self.search.current.map(|i| self.search.hits[i]) else {
            return;
        };
        let Ok(query) = self.search.query() else {
            return;
        };
        let with = self.search.replace.clone();
        self.queue(
            ctx,
            Op::Replace {
                sheets: vec![hit.0],
                cell: Some(hit),
                query,
                with,
            },
        );
    }

    /// Jumps to and selects what the name box holds (a cell, range or defined name); a
    /// new name names the selection. Says why when it cannot.
    fn go_to(&mut self, ctx: &egui::Context, input: &str) {
        let defined = self
            .doc
            .as_ref()
            .map(|d| &d.defined[..])
            .unwrap_or_default();
        let found = parse_reference(input).or_else(|| resolve_name(defined, input));
        let Some((sheet, first, last)) = found else {
            let name = input.trim();
            if is_name(name)
                && let Some(doc) = &self.doc
                && let Some(Some(v)) = doc.sheets.get(doc.active)
            {
                let (sheet, sel) = (doc.active, v.grid.selection);
                let name = name.to_owned();
                self.status = Some((text::name_defined(&name), ctx.input(|i| i.time)));
                self.queue(ctx, Op::DefineName { name, sheet, sel });
                return;
            }
            self.status = Some((text::invalid_reference().into(), f64::NAN));
            return;
        };
        if let Some(name) = sheet {
            let idx = self.doc.as_ref().and_then(|d| {
                d.names
                    .iter()
                    .position(|n| n.to_lowercase() == name.to_lowercase())
            });
            match idx {
                Some(i) => self.switch_sheet(i),
                None => {
                    self.status = Some((text::unknown_sheet(&name), f64::NAN));
                    return;
                }
            }
        }
        // The active cell is the top left one, as in Excel.
        self.goto = Some(Selection {
            anchor: last,
            cursor: first,
        });
        self.apply_goto();
    }

    /// Shows a Go to selection once its sheet is there.
    fn apply_goto(&mut self) {
        let Some(sel) = self.goto else { return };
        if let Some(v) = self.active_view() {
            v.grid.selection = sel;
            v.grid.scroll_to = Some(sel.cursor);
            self.goto = None;
        }
    }

    // ---- keyboard ----------------------------------------------------------

    fn keyboard(&mut self, ctx: &egui::Context) {
        let mut copy = None;
        let mut cut = false;
        let mut paste = None;
        let mut actions = Vec::new();
        let mut typed = String::new();
        ctx.input(|i| {
            for e in &i.events {
                match e {
                    Event::Copy => copy = Some(CopyFormat::Display),
                    Event::Cut => cut = true,
                    Event::Paste(t) => paste = Some(t.clone()),
                    Event::Text(t) => typed.push_str(t),
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => actions.push((*key, *modifiers)),
                    _ => {}
                }
            }
        });
        let editing = ctx.memory(|m| m.focused().is_some());
        let modal = self.confirm.is_some()
            || self.error.is_some()
            || self.lossy.is_some()
            || self.palette.is_some()
            || self.sort_dialog.is_some()
            || self.filter_popup.is_some();
        // Alt+= and Ctrl+; may come with the character too; it must not start editing.
        if actions
            .iter()
            .any(|&(k, m)| is_autosum(k, m) || is_today(k, m))
        {
            typed.clear();
        }
        // Typing on a cell starts editing it with what was typed.
        if !editing && !modal && !typed.is_empty() && !self.editing_cell() {
            self.start_edit(Some(typed));
            return;
        }

        for (key, m) in actions {
            let ctrl = m.command;
            let cell = self.editing_cell();
            match key {
                Key::P if ctrl && m.shift && !modal => {
                    if cell {
                        self.cancel_edit(ctx);
                    }
                    self.run(ctx, Cmd::Palette);
                }
                _ if modal => {}
                Key::Enter if cell => {
                    self.commit_edit(ctx, Some((if m.shift { -1 } else { 1 }, 0)));
                }
                Key::Tab if cell => self.commit_edit(ctx, Some((0, if m.shift { -1 } else { 1 }))),
                Key::Escape if cell => self.cancel_edit(ctx),
                Key::P if ctrl => self.run(ctx, Cmd::Print),
                Key::S if ctrl && m.shift => self.save_as(ctx, None),
                Key::S if ctrl => self.save(ctx, None),
                Key::N if ctrl && !m.shift => self.request_new(ctx),
                Key::O if ctrl => self.open_dialog(ctx),
                Key::F if ctrl => {
                    self.search.open = true;
                    self.search.focus = true;
                }
                Key::H if ctrl => self.run(ctx, Cmd::Replace),
                Key::L if ctrl && m.shift && !cell => self.toggle_filter(),
                Key::G if ctrl && !cell => self.name_focus = true,
                Key::F5 if !cell => self.name_focus = true,
                _ if is_today(key, m) && cell => self.insert_in_editor(ctx, &today_input()),
                _ if is_today(key, m) && !editing => self.start_edit(Some(today_input())),
                _ if is_autosum(key, m) && !editing && !cell => self.autosum(),
                Key::F3 => self.jump(if m.shift { -1 } else { 1 }),
                Key::Escape if self.search.open => self.search.open = false,
                Key::PageUp | Key::PageDown if ctrl => {
                    if let Some(doc) = &self.doc {
                        let next = if key == Key::PageUp {
                            doc.active.checked_sub(1)
                        } else {
                            Some(doc.active + 1)
                        };
                        if let Some(n) = next {
                            self.switch_sheet(n);
                        }
                    }
                }
                Key::C if ctrl && m.shift && !editing => copy = Some(CopyFormat::Invariant),
                Key::Plus | Key::Equals if ctrl => self.set_zoom(self.zoom_step(true)),
                Key::Minus if ctrl => self.set_zoom(self.zoom_step(false)),
                Key::Num0 if ctrl => self.set_zoom(1.0),
                _ if editing || cell => {}
                Key::Z if ctrl => self.undo(ctx, m.shift),
                Key::Y if ctrl => self.undo(ctx, true),
                Key::B if ctrl => self.toggle(ctx, false),
                Key::I if ctrl => self.toggle(ctx, true),
                Key::F2 => self.start_edit(None),
                Key::Enter if !m.shift && self.active_view().is_some() => self.start_edit(None),
                Key::Delete => self.clear_selection(ctx),
                Key::D if ctrl => self.fill_copy(ctx, Lines::Rows),
                Key::R if ctrl => self.fill_copy(ctx, Lines::Cols),
                _ => self.navigate(key, m),
            }
        }
        if let Some(f) = copy.filter(|_| !editing) {
            self.copy(ctx, f);
        }
        if cut && !editing && !modal {
            self.run(ctx, Cmd::Cut);
        }
        if let Some(t) = paste.filter(|_| !editing && !modal && !self.editing_cell()) {
            self.paste(ctx, t);
        }
        // Ctrl + mouse wheel
        let zoom = ctx.input(|i| i.zoom_delta());
        if zoom != 1.0 && self.doc.is_some() {
            self.set_zoom(self.zoom() * zoom);
        }
    }

    fn navigate(&mut self, key: Key, m: Modifiers) {
        let Some(v) = self.active_view() else { return };
        let (used_rows, used_cols) = (v.sheet.rows.max(1), v.sheet.cols.max(1));
        let page = v.grid.visible_rows();
        let g = &mut v.grid;
        let big = i64::from(u32::MAX);
        let (dr, dc) = match key {
            Key::ArrowUp if m.command => (-big, 0),
            Key::ArrowDown if m.command => (big, 0),
            Key::ArrowLeft if m.command => (0, -big),
            Key::ArrowRight if m.command => (0, big),
            Key::ArrowUp => (-1, 0),
            Key::ArrowDown => (1, 0),
            Key::ArrowLeft => (0, -1),
            Key::ArrowRight => (0, 1),
            Key::Enter => (if m.shift { -1 } else { 1 }, 0),
            Key::Tab => (0, if m.shift { -1 } else { 1 }),
            Key::PageUp => (-page, 0),
            Key::PageDown => (page, 0),
            Key::Home if m.command => (-big, -big),
            Key::End if m.command => (big, big),
            Key::Home => (0, -big),
            Key::End => (0, big),
            Key::A if m.command => {
                g.selection = Selection {
                    anchor: CellPos::new(0, 0),
                    cursor: CellPos::new(used_rows - 1, used_cols - 1),
                };
                return;
            }
            _ => return,
        };
        let jump = matches!(key, Key::Home | Key::End)
            || (m.command
                && matches!(
                    key,
                    Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                ));
        let (rows, cols) = if jump {
            (used_rows, used_cols)
        } else {
            (grid::MAX_ROWS, grid::MAX_COLS)
        };
        let extend = m.shift && !matches!(key, Key::Enter | Key::Tab);
        // Also for jumps: Ctrl+Down must not stop on a hidden last row.
        if dr != 0 && g.row_heights.has_hidden() {
            let next_r = g.row_heights.step_visible(g.selection.cursor.row, dr, rows);
            let next_c =
                (i64::from(g.selection.cursor.col) + dc).clamp(0, i64::from(cols - 1)) as u32;
            let next = CellPos::new(next_r, next_c);
            g.selection.cursor = next;
            if !extend {
                g.selection.anchor = next;
            }
        } else {
            g.selection.move_cursor(dr, dc, extend, rows, cols);
        }
        g.scroll_to = Some(g.selection.cursor);
    }

    // ---- panels ------------------------------------------------------------

    /// File, Edit, View and Format, like every office program.
    fn menu_bar(&mut self, ui: &mut egui::Ui) -> Option<Cmd> {
        let mut cmd = None;
        let view = self.active_view().is_some();
        let doc = self.doc.is_some();
        let dirty = self.dirty();
        let st = self.cursor_style();
        let frozen = self.active_view().is_some_and(|v| v.grid.frozen != (0, 0));
        let recent: Vec<PathBuf> = self.recent.existing().cloned().collect();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(text::menu_file(), |ui| {
                item(ui, &mut cmd, text::new_file(), "Ctrl+N", true, Cmd::New);
                item(ui, &mut cmd, text::open(), "Ctrl+O", true, Cmd::Open);
                ui.menu_button(text::recent(), |ui| recent_items(ui, &recent, &mut cmd));
                ui.separator();
                item(ui, &mut cmd, text::save(), "Ctrl+S", dirty, Cmd::Save);
                item(
                    ui,
                    &mut cmd,
                    text::save_as(),
                    "Ctrl+Shift+S",
                    doc,
                    Cmd::SaveAs,
                );
                ui.separator();
                let idle = doc && self.pdf.is_none();
                item(ui, &mut cmd, text::export_pdf(), "", idle, Cmd::ExportPdf);
                item(ui, &mut cmd, text::print(), "Ctrl+P", idle, Cmd::Print);
                ui.separator();
                #[cfg(any(windows, target_os = "linux"))]
                item(ui, &mut cmd, text::set_default(), "", true, Cmd::Register);
                item(ui, &mut cmd, text::settings(), "", true, Cmd::Settings);
                ui.separator();
                item(ui, &mut cmd, text::exit(), "", true, Cmd::Exit);
            });
            ui.menu_button(text::menu_edit(), |ui| {
                item(ui, &mut cmd, text::undo(), "Ctrl+Z", view, Cmd::Undo);
                item(ui, &mut cmd, text::redo(), "Ctrl+Y", view, Cmd::Redo);
                ui.separator();
                edit_items(ui, &mut cmd, view);
                ui.separator();
                row_items(ui, &mut cmd, view);
                col_items(ui, &mut cmd, view);
                ui.separator();
                item(ui, &mut cmd, text::find(), "Ctrl+F", doc, Cmd::Find);
                item(
                    ui,
                    &mut cmd,
                    text::replace_menu(),
                    "Ctrl+H",
                    doc,
                    Cmd::Replace,
                );
                item(ui, &mut cmd, text::go_to(), "Ctrl+G", view, Cmd::GoTo);
            });
            ui.menu_button(text::menu_view(), |ui| {
                let (up, down) = (self.zoom_step(true), self.zoom_step(false));
                item(ui, &mut cmd, text::zoom_in(), "Ctrl++", doc, Cmd::Zoom(up));
                item(
                    ui,
                    &mut cmd,
                    text::zoom_out(),
                    "Ctrl+-",
                    doc,
                    Cmd::Zoom(down),
                );
                item(
                    ui,
                    &mut cmd,
                    text::zoom_reset(),
                    "Ctrl+0",
                    doc,
                    Cmd::Zoom(1.0),
                );
                ui.separator();
                ui.add_enabled_ui(view, |ui| {
                    ui.menu_button(text::freeze(), |ui| freeze_items(ui, &mut cmd, frozen));
                });
                ui.separator();
                let all = Cmd::Palette;
                item(
                    ui,
                    &mut cmd,
                    text::command_palette(),
                    "Ctrl+Shift+P",
                    true,
                    all,
                );
            });
            ui.add_enabled_ui(view, |ui| {
                ui.menu_button(text::menu_format(), |ui| format_items(ui, &mut cmd, st));
            });
            ui.add_enabled_ui(view, |ui| {
                ui.menu_button(text::menu_data(), |ui| data_items(ui, &mut cmd, true));
            });
            ui.menu_button(text::menu_help(), |ui| {
                item(ui, &mut cmd, text::about(), "", true, Cmd::About);
            });
        });
        cmd
    }

    /// Menu, toolbar, formula bar and (when open) the search, top to bottom.
    fn top_bar(&mut self, ui: &mut egui::Ui) -> Option<Cmd> {
        let mut cmd = None;
        let mut start_in_bar = false;
        let mut leave_bar = false;
        let mut name_box = std::mem::take(&mut self.name_box);
        let name_focus = std::mem::take(&mut self.name_focus);
        let mut go_to = None;
        let defined = self
            .doc
            .as_ref()
            .map(|d| d.defined.clone())
            .unwrap_or_default();
        egui::Panel::top("top").show(ui, |ui| {
            cmd = self.menu_bar(ui);
            self.format_bar(ui);
            if let Some(v) = self.active_view() {
                ui.horizontal(|ui| {
                    let cur = v.grid.selection.cursor;
                    let address = ref_text(cur, cur);
                    // Name box: shows the selection, takes a cell or range to go to.
                    let id = egui::Id::unique("ferrosheet_name_box");
                    if !name_focus && !ui.memory(|m| m.has_focus(id)) {
                        name_box = ref_text(v.grid.selection.anchor, cur);
                    }
                    let resp = ui
                        .add(
                            egui::TextEdit::singleline(&mut name_box)
                                .id(id)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(80.0),
                        )
                        .accessible_name(text::name_box())
                        .on_hover_text(text::name_box_hint());
                    if name_focus {
                        resp.request_focus();
                        let mut state =
                            egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                        let all = egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(name_box.chars().count()),
                        );
                        state.cursor.set_char_range(Some(all));
                        state.store(ui.ctx(), id);
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        go_to = Some(name_box.clone());
                    }
                    if !defined.is_empty() {
                        ui.menu_button(text::names_menu(), |ui| {
                            for (name, _) in &defined {
                                if ui.button(name).clicked() {
                                    go_to = Some(name.clone());
                                    ui.close();
                                }
                            }
                        })
                        .response
                        .on_hover_text(text::names_menu_hint());
                    }
                    ui.weak(text::formula_label());
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let mut layouter = grid::formula_layouter(font);
                    // Editing: the bar edits the same text as the cell. Not editing: it
                    // shows the content, and clicking into it starts editing there.
                    let mut content;
                    let text = match &mut v.grid.edit {
                        Some(e) => &mut e.text,
                        None => {
                            content = v
                                .formulas
                                .get(&(cur.row, cur.col))
                                .cloned()
                                .unwrap_or_else(|| v.sheet.plain(cur.row, cur.col).into_owned());
                            &mut content
                        }
                    };
                    let bar = egui::TextEdit::singleline(text)
                        .id(grid::bar_id())
                        .desired_width(f32::INFINITY)
                        .layouter(&mut layouter);
                    let resp = ui.add(bar).accessible_name(&address);
                    match &mut v.grid.edit {
                        // A click on a cell while pointing takes the focus only briefly.
                        Some(e) => {
                            if resp.has_focus() {
                                e.in_bar = true;
                            } else if e.in_bar && resp.lost_focus() && e.pointing.is_none() {
                                leave_bar = true;
                            }
                        }
                        None => {
                            if resp.on_hover_text(text::formula_bar_hint()).gained_focus() {
                                start_in_bar = true;
                            }
                        }
                    }
                });
            }
            if self.search.open {
                self.search_bar(ui);
            }
            ui.add_space(2.0);
        });
        self.name_box = name_box;
        if let Some(input) = go_to {
            self.go_to(ui.ctx(), &input);
        }
        let ctx = ui.ctx().clone();
        if start_in_bar {
            self.start_edit(None);
            match self.active_view().and_then(|v| v.grid.edit.as_mut()) {
                Some(e) => {
                    e.in_bar = true;
                    e.focus = false;
                }
                None => ctx.memory_mut(|m| m.surrender_focus(grid::bar_id())),
            }
        }
        if leave_bar {
            self.commit_edit(&ctx, None);
        }
        cmd
    }

    /// Sheet tabs: click switches, double-click renames, right-click for more, "+" adds.
    fn sheet_tabs(&mut self, ui: &mut egui::Ui, cmd: &mut Option<Cmd>) {
        let Some(doc) = &self.doc else { return };
        let names = doc.names.clone();
        let active = doc.active;
        let many = names.len() > 1;
        for (i, name) in names.iter().enumerate() {
            if let Some((r, buf, focus)) = &mut self.rename
                && *r == i
            {
                let resp = ui.add(
                    egui::TextEdit::singleline(buf)
                        .id(egui::Id::unique("rename_sheet"))
                        .desired_width(120.0),
                );
                if std::mem::take(focus) {
                    resp.request_focus();
                } else if resp.lost_focus() {
                    let esc = ui.input(|i| i.key_pressed(Key::Escape));
                    if let Some((r, buf, _)) = self.rename.take() {
                        let new = buf.trim();
                        if !esc && !new.is_empty() && new != name {
                            *cmd = Some(Cmd::Rename(r, new.to_owned()));
                        }
                    }
                }
                continue;
            }
            let resp = ui
                .selectable_label(i == active, name)
                .on_hover_text(text::sheet_rename_hint());
            if resp.clicked() {
                *cmd = Some(Cmd::Switch(i));
            }
            if resp.double_clicked() {
                self.rename = Some((i, name.clone(), true));
            }
            resp.context_menu(|ui| {
                if ui.button(text::rename_sheet()).clicked() {
                    self.rename = Some((i, name.clone(), true));
                }
                if ui
                    .add_enabled(many, egui::Button::new(text::delete_sheet()))
                    .clicked()
                {
                    self.confirm_delete = Some(i);
                }
            });
        }
        if ui.button("+").on_hover_text(text::new_sheet()).clicked() {
            *cmd = Some(Cmd::NewSheet);
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) -> Option<Cmd> {
        let now = ui.input(|i| i.time);
        // a message set without access to the clock starts now
        if let Some((_, t)) = &mut self.status
            && t.is_nan()
        {
            *t = now;
        }
        let mut cmd = None;
        let mut start_update = false;
        let zoom = self.zoom();
        egui::Panel::bottom("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.doc.is_some() {
                    egui::ScrollArea::horizontal()
                        .id_salt("tabs")
                        .max_width(ui.available_width() - 420.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| self.sheet_tabs(ui, &mut cmd));
                        });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.doc.is_some() {
                        // Like Excel: − slider + and the percentage, which takes typing.
                        let mut pct = zoom * 100.0;
                        let field = ui
                            .add(
                                egui::DragValue::new(&mut pct)
                                    .range(grid::MIN_ZOOM * 100.0..=grid::MAX_ZOOM * 100.0)
                                    .speed(1.0)
                                    .max_decimals(0)
                                    .suffix(" %"),
                            )
                            .on_hover_text(text::zoom_hint());
                        if field.changed() {
                            cmd = Some(Cmd::Zoom(pct / 100.0));
                        }
                        if zoom_button(ui, "+", text::zoom_in()) {
                            cmd = Some(Cmd::Zoom(self.zoom_step(true)));
                        }
                        let slider = ui.add(
                            egui::Slider::new(
                                &mut pct,
                                grid::MIN_ZOOM * 100.0..=grid::MAX_ZOOM * 100.0,
                            )
                            .logarithmic(true)
                            .show_value(false),
                        );
                        slider.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Slider, true, "Zoom")
                        });
                        if slider.changed() {
                            cmd = Some(Cmd::Zoom(pct / 100.0));
                        }
                        if slider.double_clicked() {
                            cmd = Some(Cmd::Zoom(1.0));
                        }
                        if zoom_button(ui, "−", text::zoom_out()) {
                            cmd = Some(Cmd::Zoom(self.zoom_step(false)));
                        }
                    }
                    match &self.update {
                        Update::Ready(v) => {
                            start_update = ui.link(text::update_ready(v)).clicked();
                            ui.separator();
                        }
                        Update::Restarting(_) => {
                            ui.spinner();
                            ui.label(text::restarting());
                            ui.separator();
                        }
                        _ => {}
                    }
                    match &self.status {
                        Some((msg, t)) if now - t < STATUS_SECS => {
                            ui.label(msg);
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_secs_f64(
                                    STATUS_SECS,
                                ));
                        }
                        _ => {
                            if let Some(v) = self.active_view() {
                                let n = v.grid.selection.cell_count();
                                if v.grid.edit.is_some() {
                                    ui.label(text::editing_hint());
                                } else if n > 1 {
                                    ui.label(summary_text(v.summary(), n));
                                }
                                if let Some(f) = &v.filter
                                    && f.is_active()
                                {
                                    let (shown, total) = f.visible_count(&v.sheet);
                                    if v.grid.edit.is_some() || n > 1 {
                                        ui.separator();
                                    }
                                    ui.label(text::filter_shown(shown, total));
                                }
                            }
                        }
                    }
                });
            });
        });
        if start_update {
            self.restart_for_update(&ui.ctx().clone());
        }
        cmd
    }

    /// Right-click menus of the cells and the column and row headers.
    fn grid_menus(&mut self, out: &GridOut) -> Option<Cmd> {
        let mut cmd = None;
        let st = self.cursor_style();
        if let Some(r) = &out.body {
            r.context_menu(|ui| {
                edit_items(ui, &mut cmd, true);
                ui.separator();
                data_items(ui, &mut cmd, true);
                ui.separator();
                format_items(ui, &mut cmd, st);
            });
        }
        if let Some(r) = &out.col_hdr {
            r.context_menu(|ui| {
                item(
                    ui,
                    &mut cmd,
                    text::select_column(),
                    "",
                    true,
                    Cmd::SelectCols,
                );
                item(ui, &mut cmd, text::fit_width(), "", true, Cmd::FitCols);
                ui.separator();
                col_items(ui, &mut cmd, true);
                ui.separator();
                edit_items(ui, &mut cmd, true);
            });
        }
        if let Some(r) = &out.row_hdr {
            r.context_menu(|ui| {
                item(ui, &mut cmd, text::select_row(), "", true, Cmd::SelectRows);
                item(ui, &mut cmd, text::fit_height(), "", true, Cmd::FitRows);
                ui.separator();
                row_items(ui, &mut cmd, true);
                ui.separator();
                edit_items(ui, &mut cmd, true);
            });
        }
        cmd
    }

    fn delete_sheet_modal(&mut self, ctx: &egui::Context) {
        let Some(i) = self.confirm_delete else { return };
        let name = self
            .doc
            .as_ref()
            .and_then(|d| d.names.get(i).cloned())
            .unwrap_or_default();
        let mut delete = false;
        let resp = egui::Modal::new(egui::Id::unique("delete_sheet")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(text::delete_sheet_title());
            ui.label(text::delete_sheet_question(&name));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                delete = ui.button(text::delete()).clicked();
                if ui.button(text::cancel()).clicked() {
                    self.confirm_delete = None;
                }
            });
        });
        if resp.should_close() {
            self.confirm_delete = None;
        }
        if delete {
            self.confirm_delete = None;
            self.run(ctx, Cmd::DeleteSheet(i));
        }
    }

    fn open_sort_dialog(&mut self) {
        let Some(v) = self.active_view() else { return };
        let range = v.sheet.sort_range(&v.grid.selection);
        self.sort_dialog = Some(SortDialog {
            area: range.area,
            header: range.header,
            case_sensitive: false,
            levels: vec![SortKey {
                col: range.key,
                descending: false,
            }],
        });
    }

    fn sort_modal(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.sort_dialog.take() else {
            return;
        };
        let (tl, br) = dlg.area.bounds();
        let headers: Vec<(u32, String)> = {
            let sheet = self.active_view().map(|v| Arc::clone(&v.sheet));
            (tl.col..=br.col)
                .map(|c| {
                    let letter = column_name(c);
                    let label = if dlg.header {
                        let txt = sheet
                            .as_ref()
                            .map(|s| s.display(tl.row, c).trim().to_owned())
                            .unwrap_or_default();
                        if txt.is_empty() {
                            format!("{} {letter}", text::column_label())
                        } else {
                            format!("{letter} – {txt}")
                        }
                    } else {
                        format!("{} {letter}", text::column_label())
                    };
                    (c, label)
                })
                .collect()
        };
        let col_label = |col: u32| -> String {
            headers
                .iter()
                .find(|(c, _)| *c == col)
                .map(|(_, l)| l.clone())
                .unwrap_or_else(|| format!("{} {}", text::column_label(), column_name(col)))
        };

        let mut apply = false;
        let mut close = false;
        let resp = egui::Modal::new(egui::Id::unique("sort_dialog")).show(ctx, |ui| {
            ui.set_min_width(420.0);
            ui.heading(text::sort_title());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.checkbox(&mut dlg.header, text::sort_has_header());
                ui.add_space(12.0);
                ui.checkbox(&mut dlg.case_sensitive, text::sort_case_sensitive());
            });
            ui.separator();

            let mut swap: Option<(usize, usize)> = None;
            let mut remove: Option<usize> = None;
            let len = dlg.levels.len();
            for (i, level) in dlg.levels.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(if i == 0 {
                        text::sort_by()
                    } else {
                        text::sort_then_by()
                    });
                    ui.menu_button(col_label(level.col), |ui| {
                        for (c, label) in &headers {
                            if ui.selectable_label(level.col == *c, label).clicked() {
                                level.col = *c;
                                ui.close();
                            }
                        }
                    });
                    let dir_label = if level.descending {
                        text::sort_desc_short()
                    } else {
                        text::sort_asc_short()
                    };
                    ui.menu_button(dir_label, |ui| {
                        if ui
                            .selectable_label(!level.descending, text::sort_asc_short())
                            .clicked()
                        {
                            level.descending = false;
                            ui.close();
                        }
                        if ui
                            .selectable_label(level.descending, text::sort_desc_short())
                            .clicked()
                        {
                            level.descending = true;
                            ui.close();
                        }
                    });
                    if ui.add_enabled(i > 0, egui::Button::new("^")).clicked() {
                        swap = Some((i - 1, i));
                    }
                    if ui
                        .add_enabled(i + 1 < len, egui::Button::new("v"))
                        .clicked()
                    {
                        swap = Some((i, i + 1));
                    }
                    if ui.add_enabled(len > 1, egui::Button::new("×")).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some((a, b)) = swap {
                dlg.levels.swap(a, b);
            }
            if let Some(i) = remove {
                dlg.levels.remove(i);
            }
            ui.add_space(4.0);
            if ui.button(text::sort_add_level()).clicked() {
                let next_col = (tl.col..=br.col)
                    .find(|c| !dlg.levels.iter().any(|l| l.col == *c))
                    .unwrap_or(tl.col);
                dlg.levels.push(SortKey {
                    col: next_col,
                    descending: false,
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(text::sort_apply()).clicked() {
                    apply = true;
                }
                if ui.button(text::cancel()).clicked() {
                    close = true;
                }
            });
        });

        if resp.should_close() || close {
            return;
        }
        if apply && !dlg.levels.is_empty() {
            let range = SortRange {
                area: dlg.area,
                header: dlg.header,
                key: dlg.levels[0].col,
            };
            self.sort_multi(ctx, range, dlg.levels, dlg.case_sensitive);
        } else {
            self.sort_dialog = Some(dlg);
        }
    }

    fn toggle_filter(&mut self) {
        self.filter_popup = None;
        let Some(v) = self.active_view() else { return };
        if v.filter.is_some() {
            v.filter = None;
            v.sync_filter_hidden();
        } else {
            let f = AutoFilter::from_selection(&v.sheet, &v.grid.selection);
            v.filter = Some(f);
            v.sync_filter_hidden();
        }
    }

    fn open_filter_popup(&mut self, col: u32, anchor: egui::Pos2) {
        if self.filter_popup.as_ref().is_some_and(|p| p.col == col) {
            self.filter_popup = None;
            return;
        }
        let Some(v) = self.active_view() else { return };
        let Some(f) = &v.filter else { return };
        let all_values = f.distinct_values(&v.sheet, col);
        let selected = match f.columns.get(&col) {
            Some(set) => set.clone(),
            None => all_values.iter().map(|(s, _)| s.clone()).collect(),
        };
        self.filter_popup = Some(FilterPopup {
            col,
            anchor,
            search: String::new(),
            selected,
            all_values,
            just_opened: true,
        });
    }

    fn filter_popup_ui(&mut self, ctx: &egui::Context) {
        let Some(mut popup) = self.filter_popup.take() else {
            return;
        };
        let is_col_filtered = self
            .active_view()
            .and_then(|v| v.filter.as_ref())
            .is_some_and(|f| f.is_col_filtered(popup.col));
        let filter_area = self
            .active_view()
            .and_then(|v| v.filter.as_ref())
            .map(|f| f.area);
        let Some(area) = filter_area else { return };

        let mut apply = false;
        let mut clear = false;
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut sort_dir: Option<bool> = None;

        let resp = egui::Area::new(egui::Id::unique("filter_popup"))
            .fixed_pos(popup.anchor)
            .constrain(true)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(220.0);
                    ui.set_max_width(300.0);
                    if ui.button(text::sort_ascending()).clicked() {
                        sort_dir = Some(false);
                    }
                    if ui.button(text::sort_descending()).clicked() {
                        sort_dir = Some(true);
                    }
                    ui.separator();
                    ui.add(
                        egui::TextEdit::singleline(&mut popup.search)
                            .hint_text(text::search())
                            .desired_width(f32::INFINITY),
                    );
                    let q = popup.search.to_lowercase();
                    let matching: Vec<&(String, usize)> = popup
                        .all_values
                        .iter()
                        .filter(|(val, _)| {
                            if q.is_empty() {
                                true
                            } else {
                                let label = if val.is_empty() {
                                    text::filter_empty()
                                } else {
                                    val.as_str()
                                };
                                label.to_lowercase().contains(&q)
                            }
                        })
                        .collect();

                    let mut all_checked = !matching.is_empty()
                        && matching.iter().all(|(v, _)| popup.selected.contains(v));
                    if ui
                        .checkbox(&mut all_checked, text::filter_select_all())
                        .changed()
                    {
                        if all_checked {
                            for (v, _) in &matching {
                                popup.selected.insert(v.clone());
                            }
                        } else {
                            for (v, _) in &matching {
                                popup.selected.remove(v);
                            }
                        }
                    }

                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            for (val, count) in &matching {
                                let mut checked = popup.selected.contains(val);
                                let label = if val.is_empty() {
                                    text::filter_empty()
                                } else {
                                    val.as_str()
                                };
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut checked, label).changed() {
                                        if checked {
                                            popup.selected.insert(val.clone());
                                        } else {
                                            popup.selected.remove(val);
                                        }
                                    }
                                    ui.weak(format!("({count})"));
                                });
                            }
                        });

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button(text::filter_apply()).clicked() {
                            apply = true;
                        }
                        if ui
                            .add_enabled(is_col_filtered, egui::Button::new(text::filter_clear()))
                            .clicked()
                        {
                            clear = true;
                        }
                        if ui.button(text::cancel()).clicked() {
                            close = true;
                        }
                    });
                });
            });

        // Close on click outside the popup (ignore the opening click on the first frame).
        let just_opened = std::mem::take(&mut popup.just_opened);
        if !just_opened
            && !apply
            && !clear
            && !close
            && sort_dir.is_none()
            && ctx.input(|i| i.pointer.primary_pressed())
            && let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
            && !resp.response.rect.contains(pos)
        {
            close = true;
        }

        if let Some(descending) = sort_dir {
            let range = SortRange {
                area,
                header: true,
                key: popup.col,
            };
            self.sort_multi(
                ctx,
                range,
                vec![SortKey {
                    col: popup.col,
                    descending,
                }],
                false,
            );
            return;
        }
        if clear {
            if let Some(v) = self.active_view()
                && let Some(f) = &mut v.filter
            {
                f.clear_column(popup.col);
                v.sync_filter_hidden();
            }
            return;
        }
        if apply {
            if let Some(v) = self.active_view() {
                let sheet = Arc::clone(&v.sheet);
                if let Some(f) = &mut v.filter {
                    f.set_column(&sheet, popup.col, popup.selected);
                }
                v.sync_filter_hidden();
            }
            return;
        }
        if !close {
            self.filter_popup = Some(popup);
        }
    }

    fn poll_update(&mut self, ctx: &egui::Context) {
        match &self.update {
            Update::Downloading(rx) => match rx.try_recv() {
                Ok(found) => {
                    self.update = Update::None;
                    // Only a check the user started reports "current" or a failure.
                    let asked = matches!(self.manual_check, Some(ManualCheck::Checking));
                    // A failed check (offline) is tried again at the next start.
                    if !matches!(found, update::Found::Failed(_)) {
                        self.settings.last_check = settings::now();
                        self.settings.save();
                    }
                    self.manual_check = match found {
                        update::Found::Ready(v) => {
                            self.update = Update::Ready(v);
                            None
                        }
                        update::Found::Current => asked.then_some(ManualCheck::Current),
                        update::Found::Failed(e) => asked.then_some(ManualCheck::Failed(e)),
                    };
                }
                Err(TryRecvError::Disconnected) => self.update = Update::None,
                Err(TryRecvError::Empty) => {}
            },
            Update::Restarting(rx) => match rx.try_recv() {
                Ok(Ok(())) => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                Ok(Err(e)) => {
                    self.update = Update::None;
                    self.update_failed(e);
                }
                Err(TryRecvError::Disconnected) => self.update = Update::None,
                Err(TryRecvError::Empty) => {}
            },
            _ => {}
        }
    }

    /// Swaps in the downloaded version and starts it with the same window, file and
    /// sheet; this process then closes. Feels like a reload.
    fn restart_for_update(&mut self, ctx: &egui::Context) {
        // Unsaved changes first: save or discard, then this runs again.
        if self.dirty() {
            self.confirm = Some(After::Restart);
            return;
        }
        let restore = ctx.input(|i| {
            let vp = i.viewport();
            let inner = vp.inner_rect?;
            Some(update::Restore {
                pos: vp.outer_rect.unwrap_or(inner).min.into(),
                size: inner.size().into(),
                maximized: vp.maximized.unwrap_or(false),
                sheet: self.doc.as_ref().map_or(0, |d| d.active),
            })
        });
        let args: Vec<_> = self
            .doc
            .iter()
            .map(|d| d.path.clone().into_os_string())
            .collect();
        // Starting a fresh exe can block for seconds while the virus scanner checks
        // it, so it runs off the UI thread; the window closes once the new one runs.
        let (tx, rx) = std::sync::mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(update::restart(&args, restore));
            repaint.request_repaint();
        });
        self.update = Update::Restarting(rx);
    }

    fn update_failed(&mut self, e: String) {
        self.error = Some(e);
        self.error_title = Some(text::update_failed());
    }

    /// Starts a check the user asked for, or joins the one already running.
    fn check_now(&mut self, ctx: &egui::Context) {
        if matches!(self.update, Update::None) {
            match update::check(ctx.clone(), self.settings.beta) {
                Some(rx) => self.update = Update::Downloading(rx),
                None => {
                    self.manual_check = Some(ManualCheck::Failed(text::update_off().into()));
                    return;
                }
            }
        }
        self.manual_check = Some(ManualCheck::Checking);
    }

    fn about_modal(&mut self, ctx: &egui::Context) {
        if !self.about {
            return;
        }
        let (mut check, mut restart) = (false, false);
        let resp = egui::Modal::new(egui::Id::unique("about")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading(text::APP);
            ui.label(text::version(env!("CARGO_PKG_VERSION")));
            ui.hyperlink_to("github.com/10eputzen/ferrosheet", text::HOMEPAGE);
            ui.label(text::licence());
            ui.add_space(8.0);
            match (&self.update, &self.manual_check) {
                (Update::Ready(v), _) => {
                    restart = ui.button(text::update_ready(v)).clicked();
                }
                (Update::Restarting(_), _) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text::restarting());
                    });
                }
                (_, Some(ManualCheck::Checking)) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text::checking());
                    });
                }
                (_, found) => {
                    match found {
                        Some(ManualCheck::Current) => {
                            ui.label(text::up_to_date());
                        }
                        Some(ManualCheck::Failed(e)) => {
                            ui.label(format!("{}: {e}", text::check_failed()));
                        }
                        _ => {}
                    }
                    check = ui.button(text::check_updates()).clicked();
                }
            }
            ui.add_space(8.0);
            ui.button(text::ok()).clicked()
        });
        if check {
            self.check_now(ctx);
        }
        if restart {
            self.restart_for_update(ctx);
        }
        if resp.inner || resp.should_close() {
            self.about = false;
            self.manual_check = None;
        }
    }

    fn error_modal(&mut self, ctx: &egui::Context) {
        let Some(err) = &self.error else { return };
        let resp = egui::Modal::new(egui::Id::unique("error")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(self.error_title.unwrap_or_else(text::load_failed));
            ui.label(err);
            ui.add_space(8.0);
            ui.button(text::ok()).clicked()
        });
        if resp.inner || resp.should_close() {
            self.error = None;
            self.error_title = None;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        #[cfg(feature = "screenshot")]
        screenshot(&ctx);
        self.receive(&ctx);
        self.poll_engine(&ctx);
        self.poll_update(&ctx);
        self.poll_pdf(&ctx);

        if ctx.input(|i| i.viewport().close_requested()) && self.dirty() && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(After::Close);
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(p) = dropped {
            self.request_open(&ctx, p);
        }
        self.keyboard(&ctx);
        let after_replace = std::mem::take(&mut self.search.after_replace);
        if self.search.dirty && self.search.open && (!self.large_sheet() || after_replace) {
            self.run_search();
            if after_replace {
                self.next_after_replace();
            }
        }
        self.apply_goto();

        let mut cmd = self.top_bar(ui);
        if let Some(c) = self.bottom_bar(ui) {
            cmd = Some(c);
        }
        let zoom = self.zoom();
        let mut grid_out = None;
        egui::CentralPanel::no_frame().show(ui, |ui| match &mut self.doc {
            None => {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.25);
                    ui.weak(text::open_hint());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let w = 240.0;
                        let pad = ((ui.available_width() - w) / 2.0).max(0.0);
                        ui.add_space(pad);
                        if ui.button(text::new_button()).clicked() {
                            cmd = Some(Cmd::New);
                        }
                        if ui.button(text::open_button()).clicked() {
                            cmd = Some(Cmd::Open);
                        }
                    });
                    let recent: Vec<_> = self.recent.existing().cloned().collect();
                    if !recent.is_empty() {
                        ui.add_space(16.0);
                        ui.strong(text::recent());
                        for p in recent {
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            if ui
                                .link(name)
                                .on_hover_text(p.display().to_string())
                                .clicked()
                            {
                                cmd = Some(Cmd::OpenRecent(p));
                            }
                        }
                    }
                });
            }
            Some(doc) => match doc.sheets.get_mut(doc.active).and_then(Option::as_mut) {
                Some(v) => {
                    let active = doc.active;
                    let hits: Vec<CellPos> = if self.search.open {
                        self.search
                            .hits
                            .iter()
                            .filter(|h| h.0 == active)
                            .map(|h| h.1)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let current = self
                        .search
                        .current
                        .map(|i| self.search.hits[i])
                        .filter(|h| h.0 == active)
                        .map(|h| h.1);
                    grid_out = Some(grid::show(
                        ui,
                        &v.sheet,
                        &mut v.grid,
                        &hits,
                        current,
                        v.filter.as_ref(),
                        zoom,
                    ));
                }
                None => {
                    ui.centered_and_justified(|ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(text::loading());
                        })
                    });
                }
            },
        });
        if let Some(out) = &grid_out {
            if let Some((col, anchor)) = out.filter_click {
                self.open_filter_popup(col, anchor);
            }
            if let Some((src, fill)) = out.fill {
                self.fill(&ctx, src, fill);
            }
            if out.edit_left {
                self.commit_edit(&ctx, None);
            } else if out.double_clicked && !self.editing_cell() {
                self.start_edit(None);
            }
            if let Some(c) = self.grid_menus(out) {
                cmd = Some(c);
            }
        }
        if let Some(c) = cmd {
            self.run(&ctx, c);
        }
        self.update_title(&ctx);
        self.confirm_modal(&ctx);
        self.lossy_modal(&ctx);
        self.delete_sheet_modal(&ctx);
        self.about_modal(&ctx);
        self.settings_modal(&ctx);
        self.sort_modal(&ctx);
        self.filter_popup_ui(&ctx);
        if let Some(c) = self.palette_modal(&ctx) {
            self.run(&ctx, c);
        }
        self.error_modal(&ctx);
    }
}

/// A menu entry with its shortcut; picking it sets `cmd`.
fn item(ui: &mut egui::Ui, cmd: &mut Option<Cmd>, label: &str, keys: &str, on: bool, c: Cmd) {
    let mut b = egui::Button::new(label);
    if !keys.is_empty() {
        b = b.shortcut_text(text::shortcut(keys));
    }
    if ui.add_enabled(on, b).clicked() {
        *cmd = Some(c);
    }
}

fn edit_items(ui: &mut egui::Ui, cmd: &mut Option<Cmd>, on: bool) {
    item(ui, cmd, text::cut(), "Ctrl+X", on, Cmd::Cut);
    item(
        ui,
        cmd,
        text::copy(),
        "Ctrl+C",
        on,
        Cmd::Copy(CopyFormat::Display),
    );
    let raw = Cmd::Copy(CopyFormat::Invariant);
    item(ui, cmd, text::copy_raw(), "Ctrl+Shift+C", on, raw);
    let md = Cmd::Copy(CopyFormat::Markdown);
    item(ui, cmd, text::copy_markdown(), "", on, md);
    item(ui, cmd, text::paste(), "Ctrl+V", on, Cmd::Paste);
    item(ui, cmd, text::fill_down(), "Ctrl+D", on, Cmd::FillDown);
    item(ui, cmd, text::fill_right(), "Ctrl+R", on, Cmd::FillRight);
    item(ui, cmd, text::clear_contents(), "Del", on, Cmd::Clear);
}

fn row_items(ui: &mut egui::Ui, cmd: &mut Option<Cmd>, on: bool) {
    let above = Cmd::InsertRows(false);
    item(ui, cmd, text::insert_rows_above(), "", on, above);
    item(
        ui,
        cmd,
        text::insert_rows_below(),
        "",
        on,
        Cmd::InsertRows(true),
    );
    item(ui, cmd, text::delete_rows(), "", on, Cmd::DeleteRows);
}

fn col_items(ui: &mut egui::Ui, cmd: &mut Option<Cmd>, on: bool) {
    let left = Cmd::InsertCols(false);
    item(ui, cmd, text::insert_cols_left(), "", on, left);
    item(
        ui,
        cmd,
        text::insert_cols_right(),
        "",
        on,
        Cmd::InsertCols(true),
    );
    item(ui, cmd, text::delete_cols(), "", on, Cmd::DeleteCols);
}

fn data_items(ui: &mut egui::Ui, cmd: &mut Option<Cmd>, on: bool) {
    item(ui, cmd, text::sort_ascending(), "", on, Cmd::Sort(false));
    item(ui, cmd, text::sort_descending(), "", on, Cmd::Sort(true));
    item(ui, cmd, text::sort_dialog(), "", on, Cmd::SortDialog);
    ui.separator();
    item(
        ui,
        cmd,
        text::filter(),
        "Ctrl+Shift+L",
        on,
        Cmd::ToggleFilter,
    );
}

fn freeze_items(ui: &mut egui::Ui, cmd: &mut Option<Cmd>, frozen: bool) {
    let top = Cmd::Freeze(Some((1, 0)));
    item(ui, cmd, text::freeze_top_row(), "", true, top);
    let first = Cmd::Freeze(Some((0, 1)));
    item(ui, cmd, text::freeze_first_col(), "", true, first);
    item(
        ui,
        cmd,
        text::freeze_at_cursor(),
        "",
        true,
        Cmd::Freeze(None),
    );
    ui.separator();
    let off = Cmd::Freeze(Some((0, 0)));
    item(ui, cmd, text::unfreeze(), "", frozen, off);
}

fn format_items(ui: &mut egui::Ui, cmd: &mut Option<Cmd>, st: CellStyle) {
    let bold = egui::Button::new(text::bold_name())
        .selected(st.bold)
        .shortcut_text(text::shortcut("Ctrl+B"));
    if ui.add(bold).clicked() {
        *cmd = Some(Cmd::Bold);
    }
    let italic = egui::Button::new(text::italic_name())
        .selected(st.italic)
        .shortcut_text(text::shortcut("Ctrl+I"));
    if ui.add(italic).clicked() {
        *cmd = Some(Cmd::Italic);
    }
    ui.separator();
    let cur_pt = st.size.map_or(11, |s| (s + 5) / 10);
    ui.menu_button(text::font_size(), |ui| {
        for pt in editing::FONT_SIZES {
            if ui
                .selectable_label(cur_pt == pt, format!("{pt} pt"))
                .clicked()
            {
                *cmd = Some(Cmd::Style(StyleChange::FontSize(pt)));
                ui.close();
            }
        }
    });
    ui.menu_button(text::align(), |ui| {
        for (opt, label) in [
            (Some(HAlign::Left), text::align_left()),
            (Some(HAlign::Center), text::align_center()),
            (Some(HAlign::Right), text::align_right()),
            (None, text::align_auto()),
        ] {
            if ui.selectable_label(st.align == opt, label).clicked() {
                *cmd = Some(Cmd::Style(StyleChange::Align(opt)));
                ui.close();
            }
        }
    });
    ui.separator();
    if let Some(c) = editing::colour_and_number_menus(ui) {
        *cmd = Some(Cmd::Style(c));
    }
}

fn recent_items(ui: &mut egui::Ui, recent: &[PathBuf], cmd: &mut Option<Cmd>) {
    if recent.is_empty() {
        ui.add_enabled(false, egui::Button::new(text::no_recent()));
    }
    for p in recent {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if ui
            .button(name)
            .on_hover_text(p.display().to_string())
            .clicked()
        {
            *cmd = Some(Cmd::OpenRecent(p.clone()));
        }
    }
}

/// Screenshot builds: after a few frames (layout settled) save the window to
/// `FERROSHEET_SCREENSHOT` and close.
#[cfg(feature = "screenshot")]
fn screenshot(ctx: &egui::Context) {
    let Ok(path) = std::env::var("FERROSHEET_SCREENSHOT") else {
        return;
    };
    ctx.request_repaint();
    if ctx.cumulative_frame_nr() != 5 {
        return;
    }
    let ctx2 = ctx.clone();
    ctx.request_screenshot(move |img| {
        let [w, h] = img.resolution();
        let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
        image::save_buffer(&path, &bytes, w as u32, h as u32, image::ColorType::Rgba8)
            .expect("save screenshot");
        ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
    });
}

/// Alt+= (on German keyboards Alt+Shift+0): AutoSum.
fn is_autosum(key: Key, m: Modifiers) -> bool {
    m.alt && !m.command && (key == Key::Equals || (key == Key::Num0 && m.shift))
}

/// Ctrl+; (on German keyboards also Ctrl+.): today's date.
fn is_today(key: Key, m: Modifiers) -> bool {
    m.command && !m.alt && matches!(key, Key::Semicolon | Key::Period)
}

fn today_input() -> String {
    ferrosheet_core::today_input(text::locale())
}

/// Shown numbers keep at most ten decimals, so an average reads like Excel's.
fn short_number(n: f64) -> String {
    let n = if n.abs() < 1e15 {
        (n * 1e10).round() / 1e10
    } else {
        n
    };
    CellValue::Number(n).format(text::locale())
}

/// Average, count and sum of a selection of `cells` cells for the status bar.
fn summary_text(sum: Summary, cells: u64) -> String {
    match (sum.count, sum.average()) {
        (0, _) => text::selected(cells),
        (n, Some(avg)) => text::summary(n, Some((&short_number(avg), &short_number(sum.sum)))),
        (n, None) => text::summary(n, None),
    }
}

/// A small `+`/`−` zoom button, named for screen readers by what it does.
fn zoom_button(ui: &mut egui::Ui, glyph: &str, name: &'static str) -> bool {
    let r = ui.small_button(glyph).on_hover_text(name);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    r.clicked()
}

#[cfg(test)]
mod tests {

    //! Drive the whole app like a user would: open the demo workbook, press keys,
    //! copy, search, switch sheets. The loader runs on its own thread, so tests wait
    //! for it with [`settle`].

    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use eframe::egui::{self, Event, Key, Modifiers, OutputCommand};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use ferrosheet_core::{CellPos, CellValue, Locale, Selection, Workbook};

    use super::{App, Cmd, Engine};
    use crate::{grid, text};
    use eframe::egui::accesskit::Role;

    #[test]
    fn scroll_bars_stay_visible_and_wide() {
        let s = super::scroll_style();
        assert!(!s.floating, "bars must reserve their own space");
        assert!(s.bar_width >= 8.0 && s.handle_min_length >= 24.0);
        assert!(s.dormant_background_opacity > 0.0 && s.dormant_handle_opacity > 0.0);
    }
    fn demo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ferrosheet-core/tests/fixtures/demo.xlsx")
    }

    fn open(path: PathBuf) -> Harness<'static, App> {
        let mut h = Harness::builder()
            .with_size([900.0, 600.0])
            .build_eframe(move |cc| App::new(&cc.egui_ctx, Some(path)));
        settle(&mut h, |app| {
            app.active_view().is_some_and(|v| v.formulas_loaded)
        });
        h
    }

    /// Steps frames until `done` holds; the background loader needs real time.
    fn settle(h: &mut Harness<'_, App>, mut done: impl FnMut(&mut App) -> bool) {
        h.step(); // process queued input before checking
        let start = Instant::now();
        while !done(h.state_mut()) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "app did not settle"
            );
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        // The background loader may still repaint for a few frames: wait until it is quiet,
        // so a later `h.run()` never hits the step limit on a slow machine.
        while h.try_run().is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "app kept repainting"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn cursor(h: &mut Harness<'_, App>) -> CellPos {
        h.state_mut().active_view().unwrap().grid.selection.cursor
    }

    fn copied(h: &Harness<'_, App>) -> Option<String> {
        h.output()
            .platform_output
            .commands
            .iter()
            .find_map(|c| match c {
                OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
    }

    #[test]
    fn opens_the_first_sheet_with_values_and_formulas() {
        let mut h = open(demo());
        let doc = h.state().doc.as_ref().unwrap();
        assert_eq!(doc.names, ["Invoice", "Summary"]);
        let v = h.state_mut().active_view().unwrap();
        assert_eq!(v.sheet.display(0, 0), "Item");
        assert_eq!(v.sheet.display(2, 0), "Cable duct 2 m");
        assert_eq!(v.formulas[&(1, 3)], "=B2*C2*(1-G2)");
        assert_eq!(v.formulas[&(6, 3)], "=SUM(D2:D5)");
        assert!(h.state().error.is_none());
    }

    #[test]
    fn issue_103_the_editor_starts_with_the_exact_number_not_the_formatted_one() {
        let mut h = open(demo().with_file_name("numbers.xlsx"));
        select(&mut h, 2, 0);
        h.step();
        let v = h.state_mut().active_view().unwrap();
        assert_eq!(v.sheet.display(2, 0), "25%");
        h.key_press(Key::F2);
        settle(&mut h, |app| {
            app.active_view().is_some_and(|v| v.grid.edit.is_some())
        });
        let v = h.state_mut().active_view().unwrap();
        let text = v.grid.edit.as_ref().unwrap().text.clone();
        assert_eq!(text, CellValue::Number(0.25).format(text::locale()));
    }

    #[test]
    fn formulas_without_a_stored_result_are_shown_computed() {
        let mut h = open(demo().with_file_name("uncached.xlsx"));
        let v = h.state_mut().active_view().unwrap();
        assert_eq!(v.formulas[&(1, 3)], "=B2-C2");
        assert!(v.sheet.display(5, 3).starts_with("373"));
        assert!(h.state().error.is_none());
    }

    #[test]
    fn arrow_keys_move_and_shift_extends_the_selection() {
        let mut h = open(demo());
        h.key_press(Key::ArrowDown);
        h.key_press(Key::ArrowRight);
        h.run();
        assert_eq!(cursor(&mut h), CellPos::new(1, 1));

        h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
        h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
        h.run();
        let sel = h.state_mut().active_view().unwrap().grid.selection;
        assert_eq!(sel.anchor, CellPos::new(1, 1));
        assert_eq!(sel.cell_count(), 4);

        h.key_press_modifiers(Modifiers::COMMAND, Key::End);
        h.run();
        let (rows, cols) = {
            let v = h.state_mut().active_view().unwrap();
            (v.sheet.rows, v.sheet.cols)
        };
        assert_eq!(cursor(&mut h), CellPos::new(rows - 1, cols - 1));
    }

    #[test]
    fn select_all_and_copy_puts_tab_separated_text_on_the_clipboard() {
        let mut h = open(demo());
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(0, 0),
            cursor: CellPos::new(1, 1),
        };
        h.event(Event::Copy);
        h.step();
        assert_eq!(copied(&h).as_deref(), Some("Item\tQty\r\nScrews M4\t120"));

        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.run();
        let v = h.state_mut().active_view().unwrap();
        let all = u64::from(v.sheet.rows) * u64::from(v.sheet.cols);
        assert_eq!(v.grid.selection.cell_count(), all);
    }

    #[test]
    fn ctrl_page_down_switches_to_the_next_sheet_and_loads_it() {
        let mut h = open(demo());
        h.key_press_modifiers(Modifiers::COMMAND, Key::PageDown);
        settle(&mut h, |app| {
            app.doc.as_ref().is_some_and(|d| d.active == 1) && app.active_view().is_some()
        });
        let v = h.state_mut().active_view().unwrap();
        assert_eq!(v.sheet.display(0, 0), "Linked to the first sheet");

        // switching past the last sheet stays on it
        h.key_press_modifiers(Modifiers::COMMAND, Key::PageDown);
        h.run();
        assert_eq!(h.state().doc.as_ref().unwrap().active, 1);
        h.key_press_modifiers(Modifiers::COMMAND, Key::PageUp);
        h.run();
        assert_eq!(h.state().doc.as_ref().unwrap().active, 0);
    }

    #[test]
    fn typing_in_the_search_jumps_to_the_hit_and_f3_cycles() {
        let mut h = open(demo());
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        assert!(h.state().search.open);
        h.event(Event::Text("power".into()));
        h.run();
        assert_eq!(h.state().search.hits.len(), 1);
        assert_eq!(cursor(&mut h), CellPos::new(3, 0));
        h.get_by_label(&text::hit_counter(1, 1));

        // a query with several hits: F3 moves on, Shift+F3 back
        for _ in 0.."power".len() {
            h.key_press(Key::Backspace);
        }
        h.event(Event::Text("m".into()));
        h.run();
        assert_eq!(h.state().search.query, "m");
        let n = h.state().search.hits.len();
        assert!(n > 2, "expected several hits, got {n}");
        let first = cursor(&mut h);
        h.key_press(Key::Escape); // leave the text field, closes the search
        h.run();
        assert!(!h.state().search.open);
        h.key_press(Key::F3);
        h.run();
        assert_ne!(cursor(&mut h), first);
        h.key_press_modifiers(Modifiers::SHIFT, Key::F3);
        h.run();
        assert_eq!(cursor(&mut h), first);
    }

    #[test]
    fn regex_search_finds_patterns_and_an_invalid_one_shows_a_hint() {
        let mut h = open(demo());
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.get_by_label(text::regex()).click();
        h.run();
        assert!(h.state().search.regex);
        h.state_mut().search.focus = true;
        h.run();
        h.event(Event::Text("^pow.r".into()));
        h.run();
        assert_eq!(h.state().search.hits.len(), 1);
        assert_eq!(cursor(&mut h), CellPos::new(3, 0));

        h.event(Event::Text("(".into()));
        h.run();
        assert!(h.state().search.hits.is_empty());
        assert!(h.state().search.error.is_some());
        h.get_by_label(text::invalid_regex());
    }

    #[test]
    fn a_damaged_file_shows_an_error_instead_of_crashing() {
        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../ferrosheet-core/tests/fixtures/date.xls"),
        )
        .unwrap();
        let dir = std::env::temp_dir().join("ferrosheet-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app-damaged.xls");
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();

        let mut h = Harness::builder()
            .with_size([900.0, 600.0])
            .build_eframe(move |cc| App::new(&cc.egui_ctx, Some(path)));
        settle(&mut h, |app| app.error.is_some());
        h.get_by_label(text::load_failed());
        h.get_by_label(text::ok()).click();
        h.run();
        assert!(h.state().error.is_none());
    }

    #[test]
    fn a_missing_file_shows_an_error() {
        let mut h = Harness::builder()
            .with_size([900.0, 600.0])
            .build_eframe(|cc| App::new(&cc.egui_ctx, Some(PathBuf::from("gibt-es-nicht.xlsx"))));
        settle(&mut h, |app| app.error.is_some());
        h.get_by_label(text::load_failed());
    }

    /// A copy of a fixture in a fresh temp folder, so saving never touches the original.
    fn scratch_copy(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join("ferrosheet-tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn value(h: &mut Harness<'_, App>, r: u32, c: u32) -> CellValue {
        h.state_mut()
            .active_view()
            .unwrap()
            .sheet
            .value(r, c)
            .clone()
    }

    fn select(h: &mut Harness<'_, App>, r: u32, c: u32) {
        h.state_mut().active_view().unwrap().grid.selection = Selection::single(CellPos::new(r, c));
        h.run();
    }

    #[test]
    fn typing_on_a_cell_edits_it_and_formulas_follow() {
        let mut h = open(demo());
        let CellValue::Number(d2) = value(&mut h, 1, 3) else {
            panic!("D2 is a number")
        };
        select(&mut h, 1, 1); // B2, quantity 120
        h.event(Event::Text("10".into()));
        h.run();
        let edit = h
            .state_mut()
            .active_view()
            .unwrap()
            .grid
            .edit
            .as_ref()
            .map(|e| e.text.clone());
        assert_eq!(edit.as_deref(), Some("10"));
        // the editor has the keyboard, so the text cursor shows
        assert!(h.ctx.memory(|m| m.has_focus(grid::edit_id())));
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(10.0)
        });
        assert_eq!(cursor(&mut h), CellPos::new(2, 1));
        let CellValue::Number(new) = value(&mut h, 1, 3) else {
            panic!("D2 is still a number")
        };
        assert!((new - d2 * 10.0 / 120.0).abs() < 1e-9, "D2 {d2} -> {new}");
        assert!(h.state().dirty());

        // Ctrl+Z brings the old value back, Ctrl+Y the new one
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(120.0)
        });
        h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(10.0)
        });
    }

    #[test]
    fn escape_cancels_and_delete_clears_the_selection() {
        let mut h = open(demo());
        select(&mut h, 1, 1);
        h.key_press(Key::F2);
        h.run();
        let edit = h
            .state_mut()
            .active_view()
            .unwrap()
            .grid
            .edit
            .as_ref()
            .map(|e| e.text.clone());
        assert_eq!(edit.as_deref(), Some("120"));
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state_mut().active_view().unwrap().grid.edit.is_none());
        assert!(!h.state().dirty());

        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(1, 1),
            cursor: CellPos::new(2, 2),
        };
        h.key_press(Key::Delete);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(2, 2) == &CellValue::Empty
        });
        assert_eq!(value(&mut h, 1, 1), CellValue::Empty);
    }

    #[test]
    fn ctrl_s_saves_an_xlsx_in_place_with_values_and_formulas() {
        let path = scratch_copy("save.xlsx", &std::fs::read(demo()).unwrap());
        let mut h = open(path.clone());
        select(&mut h, 1, 1);
        h.event(Event::Text("7".into()));
        h.run();
        h.key_press(Key::Enter);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        settle(&mut h, |app| !app.dirty());

        let mut wb = Workbook::open(&path, Locale::Invariant).unwrap();
        let sheet = wb.load_sheet(0).unwrap();
        assert_eq!(sheet.value(1, 1), &CellValue::Number(7.0));
        let formulas = wb.load_formulas(0).unwrap();
        assert_eq!(formulas[&(1, 3)], "=B2*C2*(1-G2)");
    }

    #[test]
    fn a_csv_is_saved_with_its_own_delimiter_and_decimal_comma() {
        let path = scratch_copy("save.csv", "Name;Wert\r\nA;1,5\r\nB;2\r\n".as_bytes());
        let mut h = open(path.clone());
        select(&mut h, 2, 1);
        h.event(Event::Text("3.25".into()));
        h.run();
        h.key_press(Key::Enter);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        settle(&mut h, |app| !app.dirty());
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved, "Name;Wert\r\nA;1,5\r\nB;3,25\r\n");
    }

    #[test]
    fn opening_another_file_with_unsaved_changes_asks_first() {
        let mut h = open(demo());
        select(&mut h, 1, 1);
        h.event(Event::Text("1".into()));
        h.run();
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(1.0)
        });
        // opening another file asks first
        let ctx = h.ctx.clone();
        h.state_mut().request_open(&ctx, demo());
        h.run();
        h.get_by_label(&text::save_question("demo.xlsx"));
        h.get_by_label(text::cancel()).click();
        h.run();
        assert!(h.state().confirm.is_none());
        assert!(h.state().dirty());
    }

    #[test]
    fn ctrl_b_makes_the_cell_bold_and_undo_takes_it_back() {
        let mut h = open(demo());
        select(&mut h, 1, 1);
        h.key_press_modifiers(Modifiers::COMMAND, Key::B);
        settle(&mut h, |app| {
            let v = app.active_view().unwrap();
            v.sheet.style(1, 1).bold
        });
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            let v = app.active_view().unwrap();
            !v.sheet.style(1, 1).bold
        });
    }

    #[test]
    fn f2_on_a_formula_cell_edits_the_formula_not_its_result() {
        let mut h = open(demo());
        select(&mut h, 1, 3); // D2 holds a formula
        h.key_press(Key::F2);
        h.run();
        let v = h.state_mut().active_view().unwrap();
        let formula = v.formulas.get(&(1, 3)).cloned().expect("D2 has a formula");
        assert!(formula.starts_with('='), "{formula}");
        assert_eq!(v.grid.edit.as_ref().map(|e| e.text.clone()), Some(formula));
        h.key_press(Key::Escape);
        h.run();
    }

    #[test]
    fn help_about_shows_the_version_and_checks_for_updates() {
        let mut h = open(demo());
        h.get_by_label("Help").click();
        h.run();
        h.get_by_label_contains("About").click();
        h.run();
        h.get_by_label(&text::version(env!("CARGO_PKG_VERSION")));
        // Test builds never update, so the check says so instead of failing silently.
        h.get_by_label(text::check_updates()).click();
        h.run();
        h.get_by_label_contains(text::update_off());
        h.get_by_label(text::ok()).click();
        h.run();
        assert!(!h.state().about);
    }

    #[test]
    fn file_settings_turns_auto_updates_off_and_beta_on() {
        let mut h = open(demo());
        h.state_mut().settings.last_check = 123;
        h.get_by_label("File").click();
        h.run();
        h.get_by_label(text::settings()).click();
        h.run();
        assert!(h.state().settings.auto_update);
        h.get_by_label(text::auto_update()).click();
        h.run();
        h.get_by_label(text::beta_channel()).click();
        h.run();
        let s = &h.state().settings;
        assert!(!s.auto_update && s.beta);
        // a changed setting looks again at the next start
        assert_eq!(s.last_check, 0);
        assert!(!s.check_due(crate::settings::now()));
        h.get_by_label(text::ok()).click();
        h.run();
        assert!(!h.state().settings_open);
    }

    #[test]
    fn the_edit_menu_copies_and_the_format_menu_makes_bold() {
        let mut h = open(demo());
        select(&mut h, 1, 1);
        h.get_by_label("Edit").click();
        h.run();
        h.get_all_by_label_contains("Copy").next().unwrap().click();
        h.run();
        let status = h.state().status.as_ref().map(|s| s.0.clone());
        assert_eq!(status, Some(text::copied(1)));
        h.get_by_label("Format").click();
        h.run();
        h.get_by_label_contains("Bold").click();
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.style(1, 1).bold
        });
    }

    fn formula(h: &mut Harness<'_, App>, r: u32, c: u32) -> Option<String> {
        let v = h.state_mut().active_view().unwrap();
        v.formulas.get(&(r, c)).cloned()
    }

    #[test]
    fn ctrl_v_pastes_a_block_and_one_undo_takes_it_back() {
        let mut h = open(demo());
        select(&mut h, 10, 0);
        // what Excel puts on the clipboard: tabs, CRLF, a trailing line break
        h.event(Event::Paste("a\t=1+1\r\n3\t\"x\ty\"\r\n".into()));
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(10, 0) == &CellValue::Text("a".into())
        });
        assert_eq!(value(&mut h, 10, 1), CellValue::Number(2.0));
        assert_eq!(formula(&mut h, 10, 1).as_deref(), Some("=1+1"));
        assert_eq!(value(&mut h, 11, 0), CellValue::Number(3.0));
        assert_eq!(value(&mut h, 11, 1), CellValue::Text("x\ty".into()));
        let sel = h.state_mut().active_view().unwrap().grid.selection;
        assert_eq!(sel.bounds(), (CellPos::new(10, 0), CellPos::new(11, 1)));

        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(10, 0) == &CellValue::Empty
        });
        assert_eq!(value(&mut h, 11, 1), CellValue::Empty);
        assert_eq!(formula(&mut h, 10, 1), None);
    }

    #[test]
    fn pasting_cells_copied_here_moves_formulas_along_and_tiles_the_selection() {
        let mut h = open(demo());
        select(&mut h, 1, 3);
        h.event(Event::Copy);
        h.step();
        let text = copied(&h).unwrap();
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(10, 3),
            cursor: CellPos::new(11, 3),
        };
        // Windows may hand the text back with other line breaks.
        h.event(Event::Paste(format!("{text}\r\n")));
        settle(&mut h, |app| {
            app.active_view().unwrap().formulas.contains_key(&(11, 3))
        });
        assert_eq!(formula(&mut h, 10, 3).as_deref(), Some("=B11*C11*(1-G11)"));
        assert_eq!(formula(&mut h, 11, 3).as_deref(), Some("=B12*C12*(1-G12)"));

        // Text from elsewhere still pastes as text.
        select(&mut h, 13, 3);
        h.event(Event::Paste("=1+2".into()));
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(13, 3) == &CellValue::Number(3.0)
        });
        assert_eq!(formula(&mut h, 13, 3).as_deref(), Some("=1+2"));
    }

    #[test]
    fn pasting_one_value_fills_the_selection_and_the_edit_menu_offers_paste() {
        let mut h = open(demo());
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(10, 0),
            cursor: CellPos::new(12, 1),
        };
        h.event(Event::Paste("5\n".into()));
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(12, 1) == &CellValue::Number(5.0)
        });
        assert_eq!(value(&mut h, 10, 0), CellValue::Number(5.0));
        assert_eq!(value(&mut h, 11, 1), CellValue::Number(5.0));

        // The menu asks the system for the clipboard, which then arrives as a paste.
        h.get_by_label("Edit").click();
        h.run();
        h.get_by_label_contains(text::paste()).click();
        h.step();
        let asked = h.output().viewport_output.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::RequestPaste))
        });
        assert!(asked);
    }

    #[test]
    fn rows_and_columns_are_inserted_and_deleted_and_formulas_follow() {
        let mut h = open(demo());
        let item = value(&mut h, 1, 0);
        assert_eq!(formula(&mut h, 6, 3).as_deref(), Some("=SUM(D2:D5)"));
        select(&mut h, 1, 0);
        h.get_by_label("Edit").click();
        h.run();
        h.get_by_label(text::insert_rows_above()).click();
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(2, 0) == &item
        });
        assert_eq!(value(&mut h, 1, 0), CellValue::Empty);
        assert_eq!(formula(&mut h, 7, 3).as_deref(), Some("=SUM(D3:D6)"));
        assert_eq!(formula(&mut h, 2, 3).as_deref(), Some("=B3*C3*(1-G3)"));

        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 0) == &item
        });
        assert_eq!(formula(&mut h, 6, 3).as_deref(), Some("=SUM(D2:D5)"));

        // a column to the right of B, then delete it again
        select(&mut h, 0, 1);
        let header = value(&mut h, 0, 2);
        run(&mut h, Cmd::InsertCols(true));
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(0, 3) == &header
        });
        assert_eq!(formula(&mut h, 1, 4).as_deref(), Some("=B2*D2*(1-H2)"));
        select(&mut h, 0, 2);
        run(&mut h, Cmd::DeleteCols);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(0, 2) == &header
        });
        assert_eq!(formula(&mut h, 1, 3).as_deref(), Some("=B2*C2*(1-G2)"));

        // deleting a row moves the sum up and shrinks it
        select(&mut h, 2, 0);
        run(&mut h, Cmd::DeleteRows);
        settle(&mut h, |app| {
            app.active_view()
                .unwrap()
                .formulas
                .get(&(5, 3))
                .is_some_and(|f| f == "=SUM(D2:D4)")
        });
    }

    #[test]
    fn sizes_move_with_inserted_and_deleted_lines_and_come_back_on_undo() {
        let mut h = open(demo());
        let (wide, tall) = (150.0, 60.0);
        {
            let g = &mut h.state_mut().active_view().unwrap().grid;
            g.col_widths[1] = wide;
            g.row_heights.set(3, tall);
        }
        let grid = |h: &mut Harness<'_, App>| {
            let g = &h.state_mut().active_view().unwrap().grid;
            (
                g.col_widths[1],
                g.col_widths[2],
                g.row_heights.height(3),
                g.row_heights.height(4),
            )
        };
        let (w0, h0) = (grid(&mut h).1, grid(&mut h).3);

        // a column left of B: B's width moves to C
        select(&mut h, 0, 1);
        run(&mut h, Cmd::InsertCols(false));
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.col_widths[2] == wide
        });
        assert_eq!(grid(&mut h).0, w0);

        // undo takes the new column out again
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.col_widths[1] == wide
        });

        // deleting B drops its width, undo brings it back
        select(&mut h, 0, 1);
        run(&mut h, Cmd::DeleteCols);
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.col_widths[1] != wide
        });
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.col_widths[1] == wide
        });

        // a row above row 4 pushes its height down; deleting it and undoing restores it
        select(&mut h, 3, 0);
        run(&mut h, Cmd::InsertRows(false));
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.row_heights.height(4) == tall
        });
        assert_eq!(grid(&mut h).2, h0);
        select(&mut h, 4, 0);
        run(&mut h, Cmd::DeleteRows);
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.row_heights.height(4) == h0
        });
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.row_heights.height(4) == tall
        });

        // redo deletes it again
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().grid.row_heights.height(4) == h0
        });
    }

    /// An .xlsx with a filter condition, which saving cannot keep.
    fn with_condition(name: &str) -> PathBuf {
        let path = scratch_copy(name, b"");
        let mut wb = rust_xlsxwriter::Workbook::new();
        let ws = wb.add_worksheet();
        ws.write(0, 0, 1).unwrap();
        ws.autofilter(2, 0, 4, 0).unwrap();
        let over_5 = rust_xlsxwriter::FilterCondition::new()
            .add_custom_filter(rust_xlsxwriter::FilterCriteria::GreaterThan, 5);
        ws.filter_column(0, &over_5).unwrap();
        wb.save(&path).unwrap();
        path
    }

    /// What saving the file unchanged would lose.
    fn file_losses(path: &Path) -> Vec<ferrosheet_core::Loss> {
        ferrosheet_core::EditSession::open_xlsx(path, Locale::Invariant)
            .unwrap()
            .losses(&[])
    }

    fn edit_a1(h: &mut Harness<'_, App>, n: f64) {
        select(h, 0, 0);
        h.event(Event::Text(n.to_string()));
        h.run();
        h.key_press(Key::Enter);
        settle(h, |app| {
            app.active_view().unwrap().sheet.value(0, 0) == &CellValue::Number(n)
        });
    }

    #[test]
    fn overwriting_an_xlsx_that_loses_content_warns_first() {
        let path = with_condition("lossy.xlsx");
        let mut h = open(path.clone());
        edit_a1(&mut h, 2.0);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run();
        let losses = &[ferrosheet_core::Loss::Filter];
        h.get_by_label(&text::lossy_question("lossy.xlsx", losses));
        h.get_by_label(text::cancel()).click();
        h.run();
        assert!(h.state().lossy.is_none());
        assert!(h.state().dirty());
        assert_eq!(file_losses(&path), losses);

        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run();
        h.get_by_label(text::save_anyway()).click();
        settle(&mut h, |app| !app.dirty());
        assert_eq!(file_losses(&path), []);
        let mut wb = Workbook::open(&path, Locale::Invariant).unwrap();
        assert_eq!(
            wb.load_sheet(0).unwrap().value(0, 0),
            &CellValue::Number(2.0)
        );

        // nothing left to lose: the next save goes straight through
        edit_a1(&mut h, 3.0);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        settle(&mut h, |app| !app.dirty());
        assert!(h.state().lossy.is_none());
    }

    fn run(h: &mut Harness<'_, App>, cmd: Cmd) {
        let ctx = h.ctx.clone();
        h.state_mut().run(&ctx, cmd);
        // one frame only: a command may start the background loader, so callers settle
        h.step();
    }

    fn names(h: &Harness<'_, App>) -> Vec<String> {
        h.state().doc.as_ref().unwrap().names.clone()
    }

    #[test]
    fn sheets_are_added_renamed_deleted_and_undo_brings_one_back() {
        let mut h = open(demo());
        let before = names(&h);
        let n = before.len();
        h.get_by_label("+").click();
        settle(&mut h, |app| app.doc.as_ref().unwrap().names.len() == n + 1);
        assert_eq!(h.state().doc.as_ref().unwrap().active, n);
        assert!(h.state_mut().active_view().is_some());

        run(&mut h, Cmd::Rename(n, "Notes".into()));
        settle(&mut h, |app| app.doc.as_ref().unwrap().names[n] == "Notes");

        // Delete the first sheet; a sheet not loaded yet still loads by its file index.
        run(&mut h, Cmd::DeleteSheet(0));
        settle(&mut h, |app| app.doc.as_ref().unwrap().names.len() == n);
        assert_eq!(names(&h)[0], before[1]);
        run(&mut h, Cmd::Switch(0));
        settle(&mut h, |app| app.active_view().is_some());
        assert_eq!(h.state_mut().active_view().unwrap().sheet.name, before[1]);

        // Ctrl+Z brings the deleted sheet back with its values.
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.doc.as_ref().unwrap().names[0] == before[0]
        });
        run(&mut h, Cmd::Switch(0));
        settle(&mut h, |app| app.active_view().is_some());
        assert_eq!(value(&mut h, 1, 1), CellValue::Number(120.0));
    }

    #[test]
    fn deleting_a_sheet_asks_first() {
        let mut h = open(demo());
        let n = names(&h).len();
        h.state_mut().confirm_delete = Some(1);
        h.run();
        h.get_by_label("Cancel").click();
        h.run();
        assert_eq!(names(&h).len(), n);
        h.state_mut().confirm_delete = Some(1);
        h.run();
        h.get_by_label("Delete").click();
        settle(&mut h, |app| app.doc.as_ref().unwrap().names.len() == n - 1);
    }

    #[test]
    fn ctrl_plus_minus_and_zero_zoom_the_grid() {
        let mut h = open(demo());
        h.run();
        let w = h.state_mut().active_view().unwrap().grid.col_widths[0];
        h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
        h.run();
        assert_eq!(h.state().zoom(), 1.1);
        let zoomed = h.state_mut().active_view().unwrap().grid.col_widths[0];
        assert!((zoomed - w * 1.1).abs() < 0.01, "{w} -> {zoomed}");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Minus);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Minus);
        h.run();
        assert_eq!(h.state().zoom(), 0.9);
        // The status bar: − slider + like Excel.
        h.get_by_label(text::zoom_in()).click();
        h.run();
        assert_eq!(h.state().zoom(), 1.0);
        let back = h.state_mut().active_view().unwrap().grid.col_widths[0];
        assert!((back - w).abs() < 0.01);
    }

    #[test]
    fn the_start_screen_lists_recent_files() {
        let mut h = Harness::builder()
            .with_size([900.0, 600.0])
            .build_eframe(|cc| App::new(&cc.egui_ctx, None));
        h.state_mut().recent.push(&demo());
        h.run();
        h.get_by_label("demo.xlsx").click();
        settle(&mut h, |app| app.active_view().is_some());
        assert!(h.state().recent.files[0].ends_with("demo.xlsx"));
    }

    #[test]
    fn clicking_into_the_formula_bar_edits_the_cell() {
        let mut h = open(demo());
        select(&mut h, 1, 1);
        h.get_by_role_and_label(Role::TextInput, "B2").click();
        h.run();
        assert!(h.ctx.memory(|m| m.has_focus(grid::bar_id())));
        let edit = h
            .state_mut()
            .active_view()
            .unwrap()
            .grid
            .edit
            .as_ref()
            .map(|e| e.in_bar);
        assert_eq!(edit, Some(true));
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(Event::Text("55".into()));
        h.run();
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(55.0)
        });
        assert!(h.state_mut().active_view().unwrap().grid.edit.is_none());
        assert_eq!(cursor(&mut h), CellPos::new(2, 1));
    }

    #[test]
    fn a_file_that_cannot_be_edited_says_why() {
        let mut h = open(demo());
        h.state_mut().doc.as_mut().unwrap().engine = Engine::Failed("broken".into());
        h.key_press(Key::F2);
        h.run();
        assert!(h.state_mut().active_view().unwrap().grid.edit.is_none());
        h.get_by_label(text::edit_failed());
        assert!(h.state().error.as_deref().unwrap().contains("broken"));
    }

    // ---- point mode ----------------------------------------------------------

    fn at(h: &mut Harness<'_, App>, r: u32, c: u32) -> eframe::egui::Pos2 {
        h.state_mut()
            .active_view()
            .unwrap()
            .grid
            .cell_center(CellPos::new(r, c))
    }

    fn click_cell(h: &mut Harness<'_, App>, r: u32, c: u32) {
        let p = at(h, r, c);
        h.hover_at(p);
        h.run();
        for pressed in [true, false] {
            h.event(Event::PointerButton {
                pos: p,
                button: eframe::egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            // A commit starts the edit engine and its spinner: step, do not run.
            h.step();
        }
        h.step();
    }

    fn drag_cells(h: &mut Harness<'_, App>, from: (u32, u32), to: (u32, u32)) {
        let (a, b) = (at(h, from.0, from.1), at(h, to.0, to.1));
        h.hover_at(a);
        h.run();
        h.drag_at(a);
        h.run();
        for i in 1..=5 {
            h.hover_at(a + (b - a) * (i as f32 / 5.0));
            h.run();
        }
        h.drop_at(b);
        h.run();
    }

    fn edit_text(h: &mut Harness<'_, App>) -> Option<String> {
        h.state_mut()
            .active_view()
            .unwrap()
            .grid
            .edit
            .as_ref()
            .map(|e| e.text.clone())
    }

    fn number(h: &mut Harness<'_, App>, r: u32, c: u32) -> f64 {
        match value(h, r, c) {
            CellValue::Number(n) => n,
            v => panic!("({r}, {c}) is {v:?}"),
        }
    }

    #[test]
    fn clicking_and_dragging_cells_writes_references_into_a_formula() {
        let mut h = open(demo());
        let expected = number(&mut h, 1, 1)
            + (2..=4)
                .flat_map(|r| [(r, 2), (r, 3)])
                .map(|(r, c)| number(&mut h, r, c))
                .sum::<f64>();
        select(&mut h, 12, 1);
        h.event(Event::Text("=".into()));
        h.run();
        h.run();
        click_cell(&mut h, 1, 1);
        assert_eq!(edit_text(&mut h).as_deref(), Some("=B2"));
        assert!(h.ctx.memory(|m| m.has_focus(grid::edit_id())));
        // a second click replaces the reference just written
        click_cell(&mut h, 1, 0);
        click_cell(&mut h, 1, 1);
        assert_eq!(edit_text(&mut h).as_deref(), Some("=B2"));

        h.event(Event::Text("+SUM(".into()));
        h.run();
        drag_cells(&mut h, (2, 2), (4, 3));
        assert_eq!(edit_text(&mut h).as_deref(), Some("=B2+SUM(C3:D5"));
        assert_eq!(cursor(&mut h), CellPos::new(12, 1));
        h.event(Event::Text(")".into()));
        h.run();

        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            matches!(
                app.active_view().unwrap().sheet.value(12, 1),
                CellValue::Number(_)
            )
        });
        let got = number(&mut h, 12, 1);
        assert!((got - expected).abs() < 1e-9, "{got} != {expected}");
        assert!(h.state_mut().active_view().unwrap().grid.edit.is_none());
    }

    #[test]
    fn point_mode_works_from_the_formula_bar() {
        let mut h = open(demo());
        let b2 = number(&mut h, 1, 1);
        select(&mut h, 12, 1);
        h.get_by_role_and_label(Role::TextInput, "B13").click();
        h.run();
        h.event(Event::Text("=SUM(".into()));
        h.run();
        click_cell(&mut h, 1, 1);
        assert_eq!(edit_text(&mut h).as_deref(), Some("=SUM(B2"));
        assert!(h.ctx.memory(|m| m.has_focus(grid::bar_id())));
        h.event(Event::Text(")".into()));
        h.run();
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(12, 1) == &CellValue::Number(b2)
        });
    }

    #[test]
    fn outside_point_mode_a_click_on_a_cell_commits() {
        let mut h = open(demo());
        select(&mut h, 12, 1);
        h.event(Event::Text("=SU".into()));
        h.run();
        h.run();
        click_cell(&mut h, 1, 1);
        assert!(h.state_mut().active_view().unwrap().grid.edit.is_none());
        assert_eq!(cursor(&mut h), CellPos::new(1, 1));
    }

    fn status(h: &Harness<'_, App>) -> Option<String> {
        h.state().status.as_ref().map(|(s, _)| s.clone())
    }

    fn selection(h: &mut Harness<'_, App>) -> Selection {
        h.state_mut().active_view().unwrap().grid.selection
    }

    #[test]
    fn export_as_pdf_writes_the_sheet_and_ctrl_p_prints_it() {
        let mut h = open(demo());
        let dir = std::env::temp_dir().join("ferrosheet-tests").join("pdf");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("demo.pdf");
        let ctx = h.ctx.clone();
        h.state_mut().export_pdf(&ctx, path.clone(), false);
        h.run();
        h.get_by_label(text::pdf_working());
        settle(&mut h, |app| !app.pdf_busy());
        assert!(std::fs::read(&path).unwrap().starts_with(b"%PDF-"));
        assert_eq!(status(&h), Some(text::pdf_saved("demo.pdf")));

        // Ctrl+P writes to the temp folder and hands the file to the PDF viewer
        h.key_press_modifiers(Modifiers::COMMAND, Key::P);
        settle(&mut h, |app| !app.pdf_busy());
        assert_eq!(status(&h).as_deref(), Some(text::pdf_opened()));
        assert!(h.state().error.is_none());
    }

    #[test]
    fn the_status_bar_sums_averages_and_counts_the_selection() {
        let mut h = open(demo());
        // B2:C3: four numbers
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(1, 1),
            cursor: CellPos::new(2, 2),
        };
        h.run();
        let sum = [(1, 1), (1, 2), (2, 1), (2, 2)]
            .map(|(r, c)| number(&mut h, r, c))
            .iter()
            .sum::<f64>();
        let label = text::summary(
            4,
            Some((&super::short_number(sum / 4.0), &super::short_number(sum))),
        );
        h.get_by_label(&label);

        // A1:A2: text only, so just the count
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(0, 0),
            cursor: CellPos::new(1, 0),
        };
        h.run();
        h.get_by_label(&text::summary(2, None));
    }

    #[test]
    fn ctrl_h_replaces_all_matches_in_one_undo_step() {
        let mut h = open(demo());
        h.key_press_modifiers(Modifiers::COMMAND, Key::H);
        h.run();
        assert!(h.state().search.open && h.state().search.replace_open);
        h.event(Event::Text("screws".into()));
        h.run();
        h.get_by_label(text::replace_with()).click();
        h.run();
        h.event(Event::Text("Bolts".into()));
        h.run();
        h.get_by_label(text::replace_all()).click();
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 0) == &CellValue::Text("Bolts M4".into())
        });
        let n = h.state().search.hits.len().max(1);
        assert_eq!(status(&h), Some(text::replaced(n)));
        assert!(h.state().search.hits.is_empty(), "nothing left to find");

        run(&mut h, Cmd::Undo);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 0) == &CellValue::Text("Screws M4".into())
        });
    }

    #[test]
    fn replace_changes_the_current_match_only() {
        let mut h = open(demo());
        run(&mut h, Cmd::Replace);
        h.run();
        h.event(Event::Text("power".into()));
        h.run();
        assert_eq!(cursor(&mut h), CellPos::new(3, 0));
        let before = value(&mut h, 3, 0);
        h.state_mut().search.replace = "Juice".into();
        h.get_by_label(text::replace()).click();
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(3, 0) != &before
        });
        let CellValue::Text(now) = value(&mut h, 3, 0) else {
            panic!("A4 is text")
        };
        assert!(now.contains("Juice"), "{now}");
        assert_eq!(status(&h), Some(text::replaced(1)));
        assert!(h.state().search.hits.is_empty());
    }

    /// Ctrl+G, then `input` and Enter in the name box.
    fn go_to(h: &mut Harness<'_, App>, input: &str) {
        h.key_press_modifiers(Modifiers::COMMAND, Key::G);
        h.run();
        h.event(Event::Text(input.into()));
        h.run();
        h.key_press(Key::Enter);
        // scrolling to the cell animates for a few frames
        settle(h, |_| true);
    }

    #[test]
    fn the_name_box_shows_the_selection_and_goes_to_what_is_typed() {
        let mut h = open(demo());
        h.get_by_role_and_label(Role::TextInput, text::name_box());
        h.key_press_modifiers(Modifiers::COMMAND, Key::G);
        h.run();
        assert!(h.ctx.memory(|m| m.focused().is_some()), "Ctrl+G focuses it");
        h.key_press(Key::Escape);
        h.run();

        go_to(&mut h, "B200");
        assert_eq!(selection(&mut h), Selection::single(CellPos::new(199, 1)));

        go_to(&mut h, "c10:a1");
        let sel = selection(&mut h);
        assert_eq!(sel.bounds(), (CellPos::new(0, 0), CellPos::new(9, 2)));
        assert_eq!(sel.cursor, CellPos::new(0, 0));
        assert_eq!(h.state().name_box, "A1:C10");

        go_to(&mut h, "no sense");
        assert_eq!(status(&h).as_deref(), Some(text::invalid_reference()));
        go_to(&mut h, "Nowhere!A1");
        assert_eq!(status(&h), Some(text::unknown_sheet("Nowhere")));

        go_to(&mut h, "summary!B3");
        settle(&mut h, |app| {
            app.doc.as_ref().is_some_and(|d| d.active == 1) && app.active_view().is_some()
        });
        h.run();
        assert_eq!(cursor(&mut h), CellPos::new(2, 1));
    }

    #[test]
    fn a_new_name_in_the_name_box_names_the_selection_and_goes_there_later() {
        let mut h = open(demo());
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(1, 3),
            cursor: CellPos::new(4, 3),
        };
        go_to(&mut h, "Totals");
        settle(&mut h, |app| {
            app.doc.as_ref().is_some_and(|d| !d.defined.is_empty())
        });
        assert_eq!(status(&h), Some(text::name_defined("Totals")));
        let defined = h.state().doc.as_ref().unwrap().defined.clone();
        assert_eq!(defined[0].0, "Totals");

        go_to(&mut h, "A1");
        go_to(&mut h, "totals");
        let sel = selection(&mut h);
        assert_eq!(sel.bounds(), (CellPos::new(1, 3), CellPos::new(4, 3)));

        // the names menu lists it
        h.get_by_label(text::names_menu()).click();
        h.run();
        h.get_by_label("Totals");
    }

    #[test]
    fn alt_equals_sums_the_numbers_above_and_a_click_changes_the_range() {
        let mut h = open(demo());
        let d = (1..=4).map(|r| number(&mut h, r, 3)).sum::<f64>();
        select(&mut h, 5, 3); // D6, under D2:D5
        h.key_press_modifiers(Modifiers::ALT, Key::Equals);
        h.run();
        assert_eq!(edit_text(&mut h).as_deref(), Some("=SUM(D2:D5)"));
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            matches!(
                app.active_view().unwrap().sheet.value(5, 3),
                CellValue::Number(_)
            )
        });
        assert!((number(&mut h, 5, 3) - d).abs() < 1e-9);

        // the toolbar button; a click on a cell replaces the suggested range
        let b2 = number(&mut h, 1, 1);
        select(&mut h, 5, 1);
        h.get_by_label(text::autosum()).click();
        h.run();
        assert_eq!(edit_text(&mut h).as_deref(), Some("=SUM(B2:B5)"));
        click_cell(&mut h, 1, 1);
        assert_eq!(edit_text(&mut h).as_deref(), Some("=SUM(B2)"));
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(5, 1) == &CellValue::Number(b2)
        });
    }

    #[test]
    fn ctrl_semicolon_enters_todays_date() {
        let mut h = open(demo());
        select(&mut h, 11, 0);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Semicolon);
        h.run();
        assert_eq!(
            edit_text(&mut h),
            Some(ferrosheet_core::today_input(text::locale()))
        );
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            matches!(
                app.active_view().unwrap().sheet.value(11, 0),
                CellValue::DateTime(_)
            )
        });
    }

    fn drag_points(h: &mut Harness<'_, App>, a: egui::Pos2, b: egui::Pos2) {
        h.hover_at(a);
        h.run();
        h.drag_at(a);
        h.run();
        for i in 1..=5 {
            h.hover_at(a + (b - a) * (i as f32 / 5.0));
            h.run();
        }
        h.drop_at(b);
        h.step();
    }

    #[test]
    fn dragging_the_fill_handle_continues_a_series() {
        let mut h = open(demo());
        select(&mut h, 10, 0);
        h.event(Event::Paste("1\n3\n".into()));
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(11, 0) == &CellValue::Number(3.0)
        });
        let handle = h.state_mut().active_view().unwrap().grid.fill_handle();
        let target = at(&mut h, 13, 0);
        drag_points(&mut h, handle, target);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(13, 0) == &CellValue::Number(7.0)
        });
        assert_eq!(value(&mut h, 12, 0), CellValue::Number(5.0));
        assert_eq!(
            selection(&mut h).bounds(),
            (CellPos::new(10, 0), CellPos::new(13, 0))
        );
        // one undo takes the whole fill back
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(13, 0) == &CellValue::Empty
        });
        assert_eq!(value(&mut h, 11, 0), CellValue::Number(3.0));
    }

    #[test]
    fn ctrl_d_copies_the_formula_above_down_the_selection() {
        let mut h = open(demo());
        let d2 = formula(&mut h, 1, 3);
        assert_eq!(d2.as_deref(), Some("=B2*C2*(1-G2)"));
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(1, 3),
            cursor: CellPos::new(12, 3),
        };
        h.key_press_modifiers(Modifiers::COMMAND, Key::D);
        settle(&mut h, |app| {
            app.active_view().unwrap().formulas.contains_key(&(12, 3))
        });
        assert_eq!(formula(&mut h, 12, 3).as_deref(), Some("=B13*C13*(1-G13)"));
    }

    #[test]
    fn the_data_menu_sorts_the_block_around_the_cursor_and_keeps_the_header() {
        let mut h = open(demo());
        // demo: header in row 1, four items below, quantities in column B
        let names = |h: &mut Harness<'_, App>| -> Vec<String> {
            let v = h.state_mut().active_view().unwrap();
            (1..5).map(|r| v.sheet.display(r, 0).into_owned()).collect()
        };
        let before = names(&mut h);
        select(&mut h, 2, 1);
        h.get_by_label("Data").click();
        h.run();
        h.get_by_label(text::sort_ascending()).click();
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(1.0)
        });
        assert_eq!(value(&mut h, 0, 0), CellValue::Text("Item".into()));
        let qty: Vec<f64> = (1..5).map(|r| number(&mut h, r, 1)).collect();
        assert_eq!(qty, [1.0, 3.0, 15.0, 120.0]);
        // totals follow their rows
        assert_eq!(formula(&mut h, 1, 3).as_deref(), Some("=B2*C2*(1-G2)"));
        assert_eq!(number(&mut h, 1, 3), 180.0);
        assert!(status(&h).is_some_and(|s| s.contains("header row kept")));

        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(120.0)
        });
        assert_eq!(names(&mut h), before);
    }

    #[test]
    fn frozen_panes_come_from_the_file_and_the_view_menu_changes_them() {
        let dir = std::env::temp_dir().join("ferrosheet-tests").join("frozen");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("frozen.xlsx");
        let mut wb = rust_xlsxwriter::Workbook::new();
        let ws = wb.add_worksheet();
        ws.write(0, 0, "Head").unwrap();
        ws.write(1, 0, 1).unwrap();
        ws.set_freeze_panes(1, 0).unwrap();
        wb.save(&path).unwrap();

        let mut h = open(path);
        assert_eq!(h.state_mut().active_view().unwrap().grid.frozen, (1, 0));

        select(&mut h, 3, 2);
        h.get_by_label("View").click();
        h.run();
        h.get_by_label(text::freeze()).click();
        h.run();
        h.get_by_label(text::freeze_at_cursor()).click();
        h.run();
        assert_eq!(h.state_mut().active_view().unwrap().grid.frozen, (3, 2));
        run(&mut h, Cmd::Freeze(Some((0, 0))));
        assert_eq!(h.state_mut().active_view().unwrap().grid.frozen, (0, 0));
    }

    #[test]
    fn the_file_filter_is_shown_and_saved_back() {
        let dir = std::env::temp_dir()
            .join("ferrosheet-tests")
            .join("file-filter");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("filter.xlsx");
        let mut wb = rust_xlsxwriter::Workbook::new();
        let ws = wb.add_worksheet();
        for (r, v) in ["Region", "East", "West", "East"].into_iter().enumerate() {
            ws.write(r as u32, 0, v).unwrap();
            ws.write(r as u32, 1, r as f64).unwrap();
        }
        ws.autofilter(0, 0, 3, 1).unwrap();
        let east = rust_xlsxwriter::FilterCondition::new().add_list_filter("East");
        ws.filter_column(0, &east).unwrap();
        ws.set_row_hidden(2).unwrap();
        wb.save(&path).unwrap();

        let mut h = open(path.clone());
        settle(&mut h, |app| {
            app.active_view().is_some_and(|v| v.filter.is_some())
        });
        let filter = {
            let v = h.state_mut().active_view().unwrap();
            let f = v.filter.clone().unwrap();
            assert_eq!(f.visible_count(&v.sheet), (2, 3));
            assert!(v.grid.row_heights.is_hidden(2));
            f
        };
        // no warning: the filter is saved with the file
        edit_a1(&mut h, 2.0);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        settle(&mut h, |app| !app.dirty());
        assert!(h.state().lossy.is_none());
        assert_eq!(ferrosheet_core::xlsx_filter(&path, 0), Some(filter));
    }

    #[test]
    fn the_command_palette_finds_a_command_by_a_few_letters_and_runs_it() {
        let mut h = open(demo());
        select(&mut h, 2, 1);
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        h.step();
        h.step();
        assert!(h.state().palette.is_some());
        h.event(Event::Text("srt desc".into()));
        h.step();
        h.step();
        // arrows move the choice, Enter runs it
        h.key_press(Key::ArrowDown);
        h.key_press(Key::ArrowUp);
        h.step();
        h.step();
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view().unwrap().sheet.value(1, 1) == &CellValue::Number(120.0)
                && app.active_view().unwrap().sheet.value(4, 1) == &CellValue::Number(1.0)
        });
        assert!(h.state().palette.is_none());
        // typing a sheet name switches to it; Escape closes without running anything
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        h.step();
        h.step();
        assert!(h.state().palette.is_some(), "error: {:?}", h.state().error);
        h.event(Event::Text("summary".into()));
        h.step();
        h.step();
        assert_eq!(
            h.state().palette.as_ref().map(|p| p.query.as_str()),
            Some("summary")
        );
        h.key_press(Key::Enter);
        // the sheet loads in the background (a spinner keeps repainting): step, do not run
        settle(&mut h, |app| {
            app.doc.as_ref().is_some_and(|d| d.active == 1) && app.active_view().is_some()
        });
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        h.step();
        h.step();
        assert!(h.state().palette.is_some());
        h.key_press(Key::Escape);
        h.step();
        h.step();
        assert!(h.state().palette.is_none());
    }

    #[test]
    fn the_edit_menu_copies_a_markdown_table() {
        let mut h = open(demo());
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(0, 0),
            cursor: CellPos::new(2, 1),
        };
        h.run();
        h.get_by_label("Edit").click();
        h.run();
        h.get_by_label(text::copy_markdown()).click();
        h.step();
        let md = copied(&h).unwrap();
        assert!(
            md.starts_with("| Item | Qty |\n| --- | ---: |\n| Screws M4 | 120 |"),
            "{md}"
        );
    }

    #[test]
    fn can_navigate_and_add_new_row_at_bottom() {
        let mut h = open(demo());
        let rows = h.state_mut().active_view().unwrap().sheet.rows;
        // Jump to the last used cell, then press Down to move into a new row below.
        h.key_press_modifiers(Modifiers::COMMAND, Key::End);
        h.run();
        assert_eq!(cursor(&mut h).row, rows - 1);

        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(cursor(&mut h).row, rows);

        // Typing into that new row grows the sheet.
        let col = cursor(&mut h).col;
        h.event(Event::Text("New item".into()));
        h.run();
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.rows > rows && v.sheet.display(rows, col) == "New item")
        });
        assert_eq!(cursor(&mut h).row, rows + 1);
    }

    #[test]
    fn ctrl_n_creates_new_editable_workbook() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(960.0, 600.0))
            .build_eframe(|cc| App::new(&cc.egui_ctx, None));
        h.run();
        assert!(h.state().doc.is_none());

        h.key_press_modifiers(Modifiers::COMMAND, Key::N);
        h.run();
        assert!(h.state().doc.is_some());
        assert!(h.state_mut().active_view().is_some());

        // Type a number into A1, then a formula into A2.
        h.event(Event::Text("21".into()));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        h.event(Event::Text("=A1*2".into()));
        h.run();
        h.key_press(Key::Enter);
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.value(1, 0) == &CellValue::Number(42.0))
        });
        assert!(h.state().dirty());
    }

    #[test]
    fn multi_column_sort_dialog_sorts_by_multiple_keys() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(960.0, 600.0))
            .build_eframe(|cc| App::new(&cc.egui_ctx, None));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::N);
        h.run();
        // Fill a small table with duplicate primary keys in col A and numbers in col B.
        let ctx = h.ctx.clone();
        for (r, (city, qty)) in [
            ("City", "Qty"),
            ("Berlin", "10"),
            ("Hamburg", "5"),
            ("Berlin", "30"),
        ]
        .iter()
        .enumerate()
        {
            h.state_mut().queue(
                &ctx,
                super::Op::Input {
                    sheet: 0,
                    pos: CellPos::new(r as u32, 0),
                    text: (*city).into(),
                },
            );
            h.state_mut().queue(
                &ctx,
                super::Op::Input {
                    sheet: 0,
                    pos: CellPos::new(r as u32, 1),
                    text: (*qty).into(),
                },
            );
        }
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.value(3, 1) == &CellValue::Number(30.0))
        });

        // Open the sort dialog via Data -> Sort …
        h.get_by_label(text::menu_data()).click();
        h.run();
        h.get_by_label(text::sort_dialog()).click();
        h.run();
        assert!(h.state().sort_dialog.is_some());

        // Add second level (auto-picks col B), set it descending, and click Sort.
        h.get_by_label(text::sort_add_level()).click();
        h.run();
        h.state_mut().sort_dialog.as_mut().unwrap().levels[1].descending = true;
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::Button, text::sort_apply())
            .click();
        settle(&mut h, |app| {
            app.active_view().is_some_and(|v| {
                v.sheet.display(1, 0) == "Berlin"
                    && v.sheet.value(1, 1) == &CellValue::Number(30.0)
                    && v.sheet.display(2, 0) == "Berlin"
                    && v.sheet.value(2, 1) == &CellValue::Number(10.0)
                    && v.sheet.display(3, 0) == "Hamburg"
            })
        });
        assert!(h.state().sort_dialog.is_none());
    }

    #[test]
    fn autofilter_hides_rows_and_copies_visible_only() {
        let mut h = open(demo());
        // Turn AutoFilter on via Ctrl+Shift+L
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::L);
        h.run();
        assert!(h.state_mut().active_view().unwrap().filter.is_some());

        // Clicking the header dropdown button must open the popup and keep it open.
        let btn = h
            .state_mut()
            .active_view()
            .unwrap()
            .grid
            .filter_button_center(0, 0);
        h.event(Event::PointerMoved(btn));
        for pressed in [true, false] {
            h.event(Event::PointerButton {
                pos: btn,
                button: eframe::egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.step();
        }
        assert!(
            h.state().filter_popup.is_some(),
            "clicking the filter button must keep the popup open"
        );

        // Uncheck everything except "Screws M4" and click Apply.
        h.state_mut().filter_popup.as_mut().unwrap().selected =
            std::collections::BTreeSet::from(["Screws M4".to_owned()]);
        h.run();
        h.get_by_label(text::filter_apply()).click();
        h.run();
        assert!(h.state().filter_popup.is_none());

        let (shown, total) = {
            let v = h.state_mut().active_view().unwrap();
            assert!(v.grid.row_heights.has_hidden());
            assert!(!v.grid.row_heights.is_hidden(0));
            assert!(!v.grid.row_heights.is_hidden(1));
            assert!(v.grid.row_heights.is_hidden(2));
            v.filter.as_ref().unwrap().visible_count(&v.sheet)
        };
        assert_eq!(shown, 1);
        assert!(total > 1);

        // Copy A1:B5 should only include visible rows (header + Screws M4).
        h.state_mut().active_view().unwrap().grid.selection = Selection {
            anchor: CellPos::new(0, 0),
            cursor: CellPos::new(4, 1),
        };
        h.event(Event::Copy);
        h.step();
        assert_eq!(copied(&h).as_deref(), Some("Item\tQty\r\nScrews M4\t120"));

        // Pasting that copy brings only the visible rows, not the filtered-out ones.
        select(&mut h, 30, 0);
        h.event(Event::Paste("Item\tQty\r\nScrews M4\t120".into()));
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.display(31, 0) == "Screws M4")
        });
        assert_eq!(value(&mut h, 32, 0), CellValue::Empty);

        // Turning AutoFilter off unhides all rows.
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::L);
        h.run();
        let v = h.state_mut().active_view().unwrap();
        assert!(v.filter.is_none());
        assert!(!v.grid.row_heights.has_hidden());
    }

    #[test]
    fn issue_61_jumps_skip_filtered_rows_and_status_bar_counts_visible_only() {
        let dir = std::env::temp_dir()
            .join("ferrosheet-tests")
            .join("issue-61");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("filtered.xlsx");
        let mut wb = rust_xlsxwriter::Workbook::new();
        let ws = wb.add_worksheet();
        for (r, (k, n)) in [("Key", 0.0), ("keep", 1.0), ("keep", 2.0), ("drop", 4.0)]
            .into_iter()
            .enumerate()
        {
            ws.write(r as u32, 0, k).unwrap();
            if r > 0 {
                ws.write(r as u32, 1, n).unwrap();
            }
        }
        wb.save(&path).unwrap();
        let mut h = open(path);
        {
            let v = h.state_mut().active_view().unwrap();
            let mut f = ferrosheet_core::AutoFilter::from_selection(
                &v.sheet,
                &Selection::single(CellPos::new(0, 0)),
            );
            f.columns.insert(0, ["keep".to_owned()].into());
            v.filter = Some(f);
            v.sync_filter_hidden();
            assert!(v.grid.row_heights.is_hidden(3));
        }
        // the last row is filtered out: Ctrl+Down stops on the last visible one
        select(&mut h, 0, 1);
        h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowDown);
        h.run();
        let v = h.state_mut().active_view().unwrap();
        assert_eq!(v.grid.selection.cursor, CellPos::new(2, 1));
        // B1:B4 sums the visible numbers only
        v.grid.selection = Selection {
            anchor: CellPos::new(0, 1),
            cursor: CellPos::new(3, 1),
        };
        let sum = v.summary();
        assert_eq!((sum.numbers, sum.sum), (2, 3.0));
    }

    #[test]
    fn autofilter_range_moves_with_inserted_rows() {
        let mut h = open(demo());
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::L);
        h.run();
        {
            let v = h.state_mut().active_view().unwrap();
            let sheet = std::sync::Arc::clone(&v.sheet);
            let f = v.filter.as_mut().unwrap();
            f.set_column(
                &sheet,
                0,
                std::collections::BTreeSet::from(["Screws M4".to_owned()]),
            );
            v.sync_filter_hidden();
            assert!(v.grid.row_heights.is_hidden(2));
        }
        // Two rows inserted above the table: header and hidden rows move down with it.
        let ctx = h.ctx.clone();
        h.state_mut().queue(
            &ctx,
            super::Op::Lines {
                sheet: 0,
                lines: ferrosheet_core::Lines::Rows,
                insert: true,
                at: 0,
                count: 2,
            },
        );
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.display(2, 0) == "Item")
        });
        let v = h.state_mut().active_view().unwrap();
        assert_eq!(v.filter.as_ref().unwrap().header_row(), 2);
        let rh = &v.grid.row_heights;
        assert!(!rh.is_hidden(2) && !rh.is_hidden(3));
        assert!(rh.is_hidden(4), "row 2 before the insertion stays hidden");
    }

    #[test]
    fn autofilter_popup_checkboxes_keyboard_skip_clear_and_outside_click() {
        let mut h = open(demo());
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::L);
        h.run();

        let btn = h
            .state_mut()
            .active_view()
            .unwrap()
            .grid
            .filter_button_center(0, 0);
        let click = |h: &mut Harness<'_, App>, pos: egui::Pos2| {
            h.event(Event::PointerMoved(pos));
            for pressed in [true, false] {
                h.event(Event::PointerButton {
                    pos,
                    button: eframe::egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                h.step();
            }
        };

        // Open popup by clicking the header filter button.
        click(&mut h, btn);
        assert!(h.state().filter_popup.is_some());

        // Use real checkboxes inside the popup: uncheck "(Select all)", then check "Screws M4".
        h.get_by_label(text::filter_select_all()).click();
        h.run();
        h.get_by_label("Screws M4").click();
        h.run();
        h.get_by_label(text::filter_apply()).click();
        h.run();
        assert!(h.state().filter_popup.is_none());
        assert!(
            h.state_mut()
                .active_view()
                .unwrap()
                .grid
                .row_heights
                .is_hidden(2)
        );

        // Keyboard navigation from row 0 skips hidden rows (row 1 is visible, rows 2..=4 hidden).
        h.state_mut().active_view().unwrap().grid.selection = Selection::single(CellPos::new(0, 0));
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(cursor(&mut h).row, 1);
        h.key_press(Key::ArrowDown);
        h.run();
        assert!(cursor(&mut h).row > 2, "must skip hidden row 2");

        // Re-open popup and click "Clear filter" to restore all rows.
        click(&mut h, btn);
        assert!(h.state().filter_popup.is_some());
        h.get_by_label(text::filter_clear()).click();
        h.run();
        assert!(
            !h.state_mut()
                .active_view()
                .unwrap()
                .grid
                .row_heights
                .has_hidden()
        );

        // Re-open popup and click outside it to dismiss.
        click(&mut h, btn);
        assert!(h.state().filter_popup.is_some());
        click(&mut h, egui::pos2(900.0, 500.0));
        assert!(h.state().filter_popup.is_none());
    }

    #[test]
    fn toolbar_font_size_and_alignment_icons_update_cell_style() {
        let mut h = open(demo());
        // Increase font size from default 11 pt -> 12 pt, then decrease back to 11 pt (None).
        h.get_by_label(text::font_size_inc()).click();
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.style(0, 0).size == Some(120))
        });
        h.get_by_label(text::font_size_dec()).click();
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.style(0, 0).size.is_none())
        });

        // Click align-center icon -> Center, click again -> back to Automatic (None).
        h.get_by_label(text::align_center()).click();
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.style(0, 0).align == Some(ferrosheet_core::HAlign::Center))
        });
        h.get_by_label(text::align_center()).click();
        settle(&mut h, |app| {
            app.active_view()
                .is_some_and(|v| v.sheet.style(0, 0).align.is_none())
        });
    }

    #[test]
    fn fallback_font_renders_symbols_instead_of_tofu_in_grid_and_pdf() {
        let symbols_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../ferrosheet-core/tests/fixtures/symbols.xlsx");
        // symbols.xlsx also includes CJK rows whose system fonts may be absent on minimal Linux CI.
        let mut h = Harness::builder()
            .with_size([900.0, 600.0])
            .allow_missing_glyphs()
            .build_eframe(move |cc| App::new(&cc.egui_ctx, Some(symbols_path)));
        settle(&mut h, |app| {
            app.active_view().is_some_and(|v| v.formulas_loaded)
        });

        // Select B2 ("Standard → Extended") so it shows in both the grid and the formula bar,
        // and step once in both light and dark themes.
        select(&mut h, 1, 1);
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            h.ctx.set_theme(theme);
            h.step();
            assert_eq!(
                h.state_mut().active_view().unwrap().sheet.display(1, 1),
                "Standard → Extended"
            );
        }

        // Verify that egui lays out '→' and all required symbol groups using a real glyph
        // from the fallback chain rather than the replacement/tofu glyph.
        assert_eq!(
            h.state().fonts.faces()[1].name,
            ferrosheet_core::FALLBACK_FONT_NAME
        );
        let required = "←→↑↓↔⇒≤≥≠≈∑√∞±✓✗★☎©®™€£¥§─│┌■●▲";
        h.ctx.fonts_mut(|f| {
            let font_id = egui::FontId::proportional(13.0);
            let tofu = f.layout_no_wrap("\u{E000}".into(), font_id.clone(), egui::Color32::BLACK);
            let tofu_uv = tofu.rows[0].glyphs[0].uv_rect;
            for ch in required.chars() {
                let g = f.layout_no_wrap(ch.to_string(), font_id.clone(), egui::Color32::BLACK);
                let glyph = &g.rows[0].glyphs[0];
                assert_eq!(glyph.chr, ch);
                assert_ne!(
                    glyph.uv_rect, tofu_uv,
                    "character {ch:?} (U+{:04X}) fell back to the tofu glyph",
                    ch as u32
                );
            }
        });

        // Exporting the symbols sheet to PDF succeeds.
        let out = std::env::temp_dir().join("ferrosheet-symbols-test.pdf");
        let _ = std::fs::remove_file(&out);
        let ctx = h.ctx.clone();
        h.state_mut().export_pdf(&ctx, out.clone(), false);
        settle(&mut h, |app| !app.pdf_busy());
        assert!(
            h.state().error.is_none(),
            "PDF export failed: {:?}",
            h.state().error
        );
        let pdf = std::fs::read(&out).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        let _ = std::fs::remove_file(&out);
    }
}
