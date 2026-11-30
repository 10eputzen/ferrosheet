# Test fixtures

`date.xls`, `date.xlsb` and `date.ods` are copied unchanged from the
[calamine](https://github.com/tafia/calamine) test suite (`tests/`), MIT licence.

`demo.xlsx` is the demo workbook, written by
`cargo run -p ferrosheet-core --example gen_demo -- crates/ferrosheet-core/tests/fixtures/demo.xlsx`.
`styles.xlsx` holds cell formats (fills, bold and coloured text, a 14 pt title merged over
A1:B1) as another spreadsheet library writes them; `tests/styles.rs` checks them cell by cell.

`formats.xlsx`, `formats.xls` and `formats.ods` were written by openpyxl and saved by LibreOffice 24.2: cell formats,
a title merged over A1:C1, column widths (A 30, B 12 characters) and row heights (row 1
30 pt, row 4 24 pt), and a second sheet with column B 20 characters wide.
`tests/styles.rs` checks the formats, `tests/layout.rs` the widths and heights.
`native.ods` was written by hand as flat ODF and saved by LibreOffice 24.2: a named
cell style with an automatic style based on it, a column default cell style, repeated
tall rows and a cell merged over two rows and columns.

`layout.xlsb` was written by SheetJS 0.18.5: column widths, row heights and a title
merged over A1:C1. `tests/styles.rs` gives it a styles part written from the MS-XLSB
record layouts to check the cell formats, as no Excel is at hand to write one.

The robustness tests truncate and corrupt it; other `.xlsx` test files are generated at
test time with `rust_xlsxwriter`, so their content is defined in the tests.
