//! Reads the workbook on a background thread so the window never blocks.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use std::sync::Arc;

use ferrosheet_core::{Sheet, TextFormat, Workbook};

pub enum LoadMsg {
    Opened {
        names: Vec<String>,
        /// How a text file (csv, tsv) was written, so saving can write it the same way.
        text_format: Option<TextFormat>,
        /// Defined names: name and formula.
        defined: Vec<(String, String)>,
        /// Frozen (rows, columns) per sheet, as stored in an xlsx; empty otherwise.
        frozen: Vec<(u32, u32)>,
    },
    Sheet {
        idx: usize,
        sheet: Arc<Sheet>,
    },
    /// Always follows a loaded sheet (empty when the file has no readable formulas).
    Formulas {
        idx: usize,
        map: HashMap<(u32, u32), String>,
    },
    /// `sheet` is `None` when the file itself could not be opened.
    Error {
        sheet: Option<usize>,
        msg: String,
    },
}

/// Handle to the loader thread. Dropping it ends the thread.
pub struct Loader {
    requests: Sender<usize>,
    messages: Receiver<LoadMsg>,
}

impl Loader {
    /// A loader for a brand-new workbook with no backing file yet.
    pub fn empty() -> Loader {
        let (requests, _) = channel();
        let (_, messages) = channel();
        Loader { requests, messages }
    }

    /// Opens `path`, loads the first sheet and then waits for sheet requests.
    pub fn open(path: PathBuf, ctx: egui::Context) -> Loader {
        let (requests, req_rx) = channel::<usize>();
        let (msg_tx, messages) = channel();
        std::thread::spawn(move || {
            let send = |m: LoadMsg| {
                let _ = msg_tx.send(m);
                ctx.request_repaint();
            };
            let mut wb = match Workbook::open(&path, crate::text::locale()) {
                Ok(wb) => wb,
                Err(e) => {
                    return send(LoadMsg::Error {
                        sheet: None,
                        msg: crate::text::load_error(&e),
                    });
                }
            };
            send(LoadMsg::Opened {
                names: wb.sheet_names.clone(),
                text_format: wb.text_format(),
                defined: wb.defined_names(),
                frozen: ferrosheet_core::frozen_panes(&path),
            });
            let mut loaded = vec![false; wb.sheet_names.len()];
            for idx in std::iter::once(0).chain(req_rx.iter()) {
                if loaded.get(idx).copied().unwrap_or(true) {
                    continue;
                }
                loaded[idx] = true;
                let sheet = match wb.load_sheet_with_preview(idx, |p| {
                    send(LoadMsg::Sheet {
                        idx,
                        sheet: Arc::new(p),
                    })
                }) {
                    Ok(sheet) => {
                        let sheet = Arc::new(sheet);
                        send(LoadMsg::Sheet {
                            idx,
                            sheet: Arc::clone(&sheet),
                        });
                        // The sheet is already on screen; meanwhile build the search
                        // index so the first search is instant.
                        sheet.prepare_search();
                        sheet
                    }
                    Err(e) => {
                        send(LoadMsg::Error {
                            sheet: Some(idx),
                            msg: crate::text::load_error(&e),
                        });
                        continue;
                    }
                };
                // Formulas are extra information for the formula bar; a file without
                // readable formulas simply shows values only.
                let map = wb.load_formulas(idx).unwrap_or_default();
                if let Some(filled) = wb.fill_missing_results(idx, &sheet, &map) {
                    send(LoadMsg::Sheet {
                        idx,
                        sheet: Arc::new(filled),
                    });
                }
                send(LoadMsg::Formulas { idx, map });
            }
        });
        Loader { requests, messages }
    }

    pub fn request_sheet(&self, idx: usize) {
        let _ = self.requests.send(idx);
    }

    pub fn poll(&self) -> Vec<LoadMsg> {
        self.messages.try_iter().collect()
    }
}
