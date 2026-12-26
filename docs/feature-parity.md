# Feature parity with LibreOffice Calc (rough)

ferrosheet is a viewer first. This table shows where it stands against LibreOffice Calc,
so nobody expects an office suite. ✅ done · 🟡 planned · ❌ out of scope

Spreadsheet functions (SUM, VLOOKUP, …) have their own list: [function parity](feature-parity-functions.md).

| Feature | LibreOffice Calc | ferrosheet |
| --- | --- | --- |
| **Files** | | |
| Open xls, xlsx, xlsm, xlsb, ods | ✅ | ✅ |
| Open csv, tsv | ✅ (import dialog) | ✅ delimiter, encoding and decimals detected, no dialog; codes with leading zeros stay text |
| Open other formats (Numbers, dbf, html, xml, Lotus) | ✅ | ❌ |
| Save | all formats | 🟡 xlsx and csv in place, other formats as `.xlsx`. An xlsx keeps values, formulas, cell formatting, number formats, merged cells, widths, heights, frozen panes, links, conditional formatting, names and AutoFilters with value lists; comments, drop-downs, tables, charts/pictures, pivot tables, print settings and sheet protection; filter conditions (greater than, top 10, colour) are lost, and ferrosheet warns before overwriting such a file |
| Export PDF, html | ✅ | 🟡 PDF of the sheet or selection on A4 portrait; no html |
| Password-protected files | ✅ | ❌ |
| Templates | ✅ | ❌ |
| Drag & drop, open via file association | ✅ | ✅ / 🟡 Windows registration |
| Start-up and load time | seconds | ✅ window < 300 ms, 100k×30 cells: first rows after 11 ms, all in ~0.7 s |
| Install size | ~350 MB | ✅ single 8 MB exe |
| Automatic updates | via system or download | ✅ downloaded in the background, restart in an instant; manual check in *Help → About*, once a day, opt-out and beta channel in *File → Settings* |
| **Viewing** | | |
| Multiple sheets, switch with Ctrl+PgUp/PgDn | ✅ | ✅ |
| Cell values: numbers, text, dates, durations, booleans, errors | ✅ | ✅ |
| Number formats from the file (currency, custom) | ✅ | 🟡 xlsx, xls, xlsb and ods: currency, percent, thousands, exponents, custom formats with sections and conditions; no fractions, no colours such as `[Red]`, dates always in the default format |
| Cell formatting from the file (fonts, colours, borders) | ✅ | 🟡 xlsx, xls, xlsb and ods: fill, text colour, size, bold, italic, horizontal alignment, merged cells, column widths and row heights; no borders or font faces |
| Merged cells | ✅ | ❌ |
| Freeze panes | ✅ | ✅ top row, first column or at the cursor (*View → Freeze panes*); read from xlsx files. Changing them is not saved yet |
| Hidden rows and columns | ✅ | ❌ |
| Column width and row height: drag, double-click autofit | ✅ | ✅ |
| Zoom | ✅ | ✅ grid only, 50–300 %, Ctrl+Plus/Minus/0 or Ctrl+wheel |
| Add, rename, delete sheets | ✅ | ✅ "+" tab, double-click or right-click a tab |
| Recent files | ✅ | ✅ *File → Recent* and the start screen |
| Split window, several windows on one file | ✅ | ❌ |
| Light and dark mode | ✅ | ✅ |
| Interface language | many | German, English |
| **Finding and selecting** | | |
| Search, current or all sheets, match case | ✅ | ✅ |
| Search with regex | ✅ | ✅ toggle next to "All sheets", invalid pattern shows a hint |
| Replace | ✅ | ✅ Ctrl+H or *Edit → Replace…*: one match or all at once (one undo step, says how many cells), also inside formulas; regex groups with `$1` |
| Name box, go to a cell or range (`B200`, `Sheet2!A1`, `A1:C10`) | ✅ | ✅ Ctrl+G or F5; also defined names, listed under *Names* next to the box |
| Select cells, rows, columns, all | ✅ | ✅ |
| Copy as tab-separated text (pastes into Excel, Sheets, mail) | ✅ | ✅ plus raw values with Ctrl+Shift+C, and as a Markdown table |
| Sort | ✅ | ✅ by the cursor's column, ascending or descending (*Data* menu, right-click); one cell sorts the block around it and keeps a header row; one undo step |
| Filter | ✅ | ✅ AutoFilter by value list (*Data → Filter*, Ctrl+Shift+L); read from and saved to xlsx |
| Sum, average and count of the selection in the status bar | ✅ | ✅ |
| **Editing** | | |
| Edit cells | ✅ | ✅ |
| Undo, redo | ✅ | ✅ |
| Paste | ✅ | ✅ tab-separated text from Excel, Sheets or ferrosheet (Ctrl+V, *Edit → Paste*); a block repeats over a selection that is a multiple of its size; one undo step; cells copied inside ferrosheet keep formatting and move relative references, text from other apps is pasted as values |
| Insert and delete rows, columns, sheets | ✅ | ✅ right-click a row/column header or *Edit*; formulas follow. Undoing a delete brings the cells back, but formulas that pointed into them stay `#REF!` (engine limitation) |
| Format cells: bold, italic, colour, number format | ✅ | ✅ shown for what is set in ferrosheet |
| Format cells: fonts, borders, alignment, styles | ✅ | ❌ |
| Merge cells | ✅ | ❌ |
| Autofill (drag a series) | ✅ | ✅ drag the fill handle: numbers, numbered text, weekdays and months continue, formulas move along; Ctrl+D / Ctrl+R fill down and right |
| AutoSum (Σ, Alt+=), today's date (Ctrl+;) | ✅ | ✅ the range can be changed by clicking cells before Enter; on German keyboards also Ctrl+. |
| Data validation, drop-down lists | ✅ | ❌ |
| Cell and sheet protection | ✅ | ❌ |
| **Formulas and analysis** | | |
| Show the formula of a cell | ✅ | ✅ (formula bar) |
| Recalculate | ✅ | ✅ via IronCalc once editing starts, see [function parity](feature-parity-functions.md); before that the results stored in the file |
| Enter formulas | ✅ | ✅ in English (`=SUM(A1:A3)`) |
| Pick references by clicking or dragging while typing a formula, coloured references | ✅ | ✅ in the cell and the formula bar |
| Named ranges | ✅ | ✅ go to them from the name box; typing a new name names the selection (workbook-wide); used in formulas; kept when saving xlsx. No dialog to rename or delete yet |
| Goal seek, solver, scenarios, what-if tables | ✅ | ❌ |
| Pivot tables | ✅ | ❌ |
| Conditional formatting | ✅ | ❌ |
| Charts | ✅ | ❌ |
| Statistics dialogs (regression, sampling, …) | ✅ | ❌ |
| Links to other files and external data | ✅ | ❌ |
| **Everything else** | | |
| Images, shapes, comments, hyperlinks | ✅ | ❌ |
| Forms and controls (buttons, check boxes) | ✅ | ❌ |
| Macros, scripting | ✅ | ❌ |
| Print, page layout | ✅ | 🟡 prints through the system's PDF viewer; no page setup, print area or headers yet |
| Spell check | ✅ | ❌ |
| Collaboration, change tracking | partly | ❌ |
| Command search (find any command by typing) | ❌ (only in the help search) | ✅ Ctrl+Shift+P: commands, sheets and recent files, with shortcuts |
| Settings dialog | ✅ | 🟡 update options only (*File → Settings*) |

**Rough parity:** for "open, read, find, copy" ferrosheet covers the everyday path completely
and is far faster. Measured against everything Calc can do it is maybe 5 %, on purpose.
