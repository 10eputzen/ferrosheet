# ferrosheet

[![CI](https://github.com/10eputzen/ferrosheet/actions/workflows/ci.yml/badge.svg)](https://github.com/10eputzen/ferrosheet/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/10eputzen/ferrosheet)](https://github.com/10eputzen/ferrosheet/releases)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

A fast, lightweight spreadsheet viewer written in Rust. Opens `.xls`, `.xlsx`, `.xlsm`, `.xlsb`,
`.ods` and `.csv`, shows them in under a second and gets out of the way.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshot-light.png">
  <img alt="ferrosheet showing an invoice workbook with an active AutoFilter, the formatting toolbar and a selected range" src="docs/screenshot-dark.png">
</picture>

## Why

I don't have a Microsoft licence any more, and I have no appetite for an office suite that
takes ages to start just so I can look at a file someone emailed me. I only want to open my
Excel files, find something, copy a few cells. With an AI subscription at hand the obvious
question was: why not port that small piece to Rust?

## What it does

- Opens xls, xlsx, xlsm, xlsb and ods, including multiple sheets
- Opens csv and tsv without questions: delimiter, encoding and decimal separator are
  detected; numbers become numbers, while postcodes, IDs and dates stay exactly as written
- Numbers, text, dates, durations, booleans and error values; formulas show their stored
  result in the cell and the formula itself in the formula bar
- Shows the cell formats of xlsx files as Excel does: fill colours, bold, italic and
  coloured text, font sizes, horizontal alignment and merged cells
- Shows numbers in the number format the file has for them (currency, percent, thousands,
  custom ones); the formula bar has the exact value
- Search across the current sheet or all sheets, as plain text or regular expression
- Select cells, rows, columns or everything; copy as tab-separated text that pastes into
  Excel, Google Sheets or an email, and paste such text back in (Ctrl+V). Cells copied
  inside ferrosheet keep their formatting, and relative references in formulas move along. *Edit → Copy as Markdown table* puts the selection on the clipboard as a table for
  chats, issues and notes
- Drag the small square at the corner of the selection to continue it: series such as
  1, 2, 3 · Item 1, Item 2 · Mon, Tue · Jan, Feb go on, other cells are repeated and
  formulas move along. Ctrl+D and Ctrl+R copy the first row or column over the selection
- Sort by a column, ascending or descending (*Data* menu or right-click): one cell sorts
  the whole block around it and keeps a header row on top; rows move as a whole with
  their formatting and formulas
- Insert and delete rows and columns; formulas follow the cells they refer to
- Edit cells and formulas with recalculation ([IronCalc](https://github.com/ironcalc/IronCalc)),
  undo and redo, bold, italic, text and fill colour, number formats
- Build formulas by pointing: after `=`, an operator or `(`, click a cell or drag over a
  range to insert its reference; each reference gets its own colour in the formula and
  a matching frame in the grid
- Save xlsx and csv in place (csv keeps its delimiter, encoding and decimal separator);
  xls, xlsb and ods are saved as a new `.xlsx`. An xlsx keeps values, formulas, its
  formatting, filters, drop-down lists, comments, page setup, tables, charts, pictures,
  pivot tables and sheet protection, and they move along with inserted and deleted rows and columns. If one of
  them cannot be kept, ferrosheet names it before overwriting the file
- Freeze the top row, the first column or everything above and left of the cursor
  (*View → Freeze panes*); frozen panes stored in an xlsx are shown that way when it opens
- Resize columns and rows by dragging, double-click an edge to fit the content
- Export the sheet or the selection as a PDF, with the column widths, fills, fonts and
  grid lines of the screen (*File → Export as PDF*); Ctrl+P opens that PDF in the system's
  viewer for printing. Paper size, orientation, margins, scaling and print area come from
  the `.xlsx` file, otherwise A4 portrait
- Every command, sheet and recent file a few keystrokes away: Ctrl+Shift+P opens a
  searchable list with the shortcut of each command
- Light and dark mode, following the system
- Damaged files end in an error message, never in a crash

It is a viewer first, with simple editing. See the [roadmap](docs/roadmap.md) and the honest
[comparison with LibreOffice Calc](docs/feature-parity.md).
The interface follows the system language: German on a German system, English everywhere
else (dates as `2026-11-02`, decimal point). Set `FERROSHEET_LANG=de` or `en` to override.

## Performance

Measured on a desktop PC with Windows 11, release build:

| | |
| --- | --- |
| Window visible | < 300 ms |
| Open a 100 000 × 30 `.xlsx` (11.7 MB): first rows / whole sheet | 11 ms / 0.73 s |
| Search 3 million cells | 45 ms (index built in the background after loading) |
| Download size | single `.exe` of about 12 MB, no installer |

Reproduce with `cargo run --release -p ferrosheet-core --example gen_big` and
`cargo run --release -p ferrosheet-core --example bench_load -- target/big.xlsx`.

## Install

Download the latest build from [Releases](https://github.com/10eputzen/ferrosheet/releases).

- **Windows installer:** run `ferrosheet-windows-x86_64-setup.exe`. It installs for the current
  user only (no admin rights) to `%LOCALAPPDATA%\Programs\ferrosheet`, adds a Start menu entry,
  puts ferrosheet into *Open with* and can be removed under *Settings → Apps*. The installer
  is not signed yet, so SmartScreen warns: *More info → Run anyway*. Its last page offers to
  open the settings page where you pick ferrosheet as the default app.
- **Windows portable:** unzip and run `ferrosheet.exe`. The exe is not signed yet, so SmartScreen warns
  on first start: *More info → Run anyway*. To open spreadsheets with a double-click, choose
  *File → Set as default app …* (or run `ferrosheet.exe --register`) once and pick ferrosheet
  in the settings page that opens. If you move the exe later, the next start updates the
  association. `--unregister` removes it again. All of this only touches the current user's
  registry.
- **Linux (x86_64):** download `ferrosheet-linux-x86_64.AppImage`, make it executable
  (`chmod +x`) and start it. To open spreadsheets with a double-click and see ferrosheet in the
  application menu, choose *File → Set as default app …* (or run it with `--register`) once; this
  writes a desktop entry and the icon to `~/.local/share` and sets the default with `xdg-mime`.
  If you move the AppImage later, the next start updates the entry. `--unregister` removes it.
  Without FUSE, start it with `--appimage-extract-and-run`. The plain binary is still there as
  `ferrosheet-linux-x86_64.tar.gz`. Built on Ubuntu 22.04, needs an X11 or Wayland desktop
  with OpenGL.
- **macOS:** not yet, see [#7](https://github.com/10eputzen/ferrosheet/issues/7).

**Updates:** at start, at most once a day, ferrosheet asks GitHub for the latest release tag, in
the background and nothing else is sent. If there is a newer version, it is downloaded in the background too, and only
then the status bar offers a restart. The restart is instant and comes back with the same
window, file and sheet; without it, the next start picks up the new version. Every release is
signed, and a download without a valid signature is discarded. If the new version fails right
after starting, the previous one comes back and that version is skipped. *File → Settings* turns
the automatic check off or switches to beta versions (pre-releases); *Help → About* checks right
away. Set `FERROSHEET_NO_UPDATE=1` to turn every check off. Needs Windows 11 or a Linux with
`curl` (and `tar` for the tar.gz build); the AppImage replaces itself, so its folder has to be
writable.

From source, with Rust installed:

```bash
cargo install --path crates/ferrosheet
```

## Keyboard

| Keys | Action |
| --- | --- |
| Ctrl+Shift+P | All commands: type a few letters of a command, sheet or recent file, Enter runs it |
| Ctrl+O | Open a file (or drop it on the window) |
| Arrows, Tab | Move; Shift extends the selection (Shift+Tab moves back) |
| Typing, F2, Enter, double-click, click into the formula bar | Edit the cell; Enter saves and moves down, Tab right, Esc cancels |
| Delete | Empty the selected cells |
| Ctrl+Z, Ctrl+Y | Undo, redo |
| Ctrl+B, Ctrl+I | Bold, italic |
| Ctrl+S, Ctrl+Shift+S | Save, save as `.xlsx` |
| Ctrl+P | Print: opens the sheet or selection as a PDF in the system's viewer |
| Ctrl+Arrows, Home/End, Ctrl+Home/End | Jump to the edge of the sheet or row |
| Page Up / Page Down | Scroll a screen |
| Ctrl+A | Select everything |
| Ctrl+C | Copy as shown |
| Ctrl+Shift+C | Copy raw values (dot as decimal separator, ISO dates) |
| Ctrl+F, F3, Shift+F3, Esc | Search, next hit, previous hit, close |
| Ctrl+Page Up / Page Down | Previous / next sheet |
| Ctrl+X | Cut (copy, then empty the cells) |
| Ctrl+V | Paste at the selection; a block repeats over a selection that is a multiple of its size |
| Ctrl+D, Ctrl+R | Fill down, fill right (copy the first row or column; a single row or column takes the one before it) |
| Ctrl+Plus, Ctrl+Minus, Ctrl+0, Ctrl+wheel | Zoom the grid in, out, back to 100 % |

Mouse: drag the fill handle (the square at the bottom-right of the selection) to fill a series,
click a column or row header to select it, drag a header edge to resize,
double-click an edge to fit. Right-click cells or headers for the usual menu; the headers
also insert and delete rows and columns.
Sheet tabs: "+" adds a sheet, double-click renames, right-click renames or deletes.
Everything is also in the menu bar (File, Edit, View, Format, Data).

## How it is built

- [`ferrosheet-core`](crates/ferrosheet-core): reading files via [calamine](https://github.com/tafia/calamine),
  value formatting, selection, search and copy, page layout and PDF writing via
  [krilla](https://github.com/LaurenzV/krilla). No UI dependency.
- [`ferrosheet`](crates/ferrosheet): the app, [egui](https://github.com/emilk/egui)/eframe. Loading
  runs on a background thread; the grid only paints the visible cells, so a million rows
  scroll as smoothly as ten.

## Tests

```bash
cargo test --workspace
```

- Unit tests for formatting, selection, search and copy
- Robustness tests that truncate and corrupt every fixture and assert the reader never panics
- UI tests with [egui_kittest](https://github.com/emilk/egui/tree/main/crates/egui_kittest) that
  drive the whole app: open a workbook, press keys, copy, search, switch sheets, resize columns
- CI runs format, clippy and tests on Windows and Linux on every push; test coverage is measured weekly

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at
your option. Test fixtures `date.*` come from the calamine test suite (MIT). Embedded fallback
fonts and their licenses are listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
