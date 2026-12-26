//! Core of ferrosheet: loading spreadsheets into a display-ready model,
//! selection and clipboard text, and search. No GUI dependencies.

mod csv;
mod edit;
mod filter;
mod fonts;
mod formula;
mod frozen;
mod keep;
mod layout;
mod losses;
mod numfmt;
mod ods;
mod package;
mod pdf;
mod print;
mod search;
mod selection;
mod sheet;
mod sort;
mod styles;
mod value;
mod workbook;
mod xls;
mod xlsb;
mod xlsx_filter;

pub use csv::{Encoding, TextFormat, write as write_csv};
pub use edit::{CellUpdate, EditSession, Fill, LineChange, Lines, NumberFormat, StyleChange};
pub use filter::AutoFilter;
pub use fonts::{
    FALLBACK_FONT, FALLBACK_FONT_NAME, FontBytes, FontChain, FontFace, PRIMARY_FONT,
    PRIMARY_FONT_NAME,
};
pub use formula::{
    FormulaRef, accepts_ref, find_refs, is_name, parse_reference, ref_slot, ref_text, resolve_name,
    splice,
};
pub use frozen::frozen_panes;
pub use layout::Layout;
pub use losses::Loss;
pub use pdf::write_pdf;
pub use print::{A4, DEFAULT_SIZE, MAX_PAGES, Page, PageSetup, Rect, Text, TooManyPages, paginate};
pub use search::{Query, find_all};
pub use selection::{CellPos, CopyFormat, Selection, copy_text, copy_text_visible};
pub use sheet::{CellStyle, HAlign, Sheet, Summary};
pub use sort::{SortKey, SortRange, sort_order, sort_order_multi};
pub use value::{CellError, CellValue, Locale, today_input};
pub use workbook::{EXTENSIONS, LoadError, PREVIEW_ROWS, Workbook, cell_address, column_name};
pub use xlsx_filter::{SheetFilter, xlsx_filter};
