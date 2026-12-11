//! Writes the Unicode symbols test fixture:
//! `cargo run -p ferrosheet-core --example gen_symbols -- crates/ferrosheet-core/tests/fixtures/symbols.xlsx`
//! Neutral test strings covering arrows, math, symbols, box drawing, accents and non-Latin scripts.
use rust_xlsxwriter::{Format, Workbook};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "crates/ferrosheet-core/tests/fixtures/symbols.xlsx".into());
    let bold = Format::new().set_bold();

    let mut wb = Workbook::new();
    let ws = wb.add_worksheet().set_name("Symbols")?;
    ws.write_string_with_format(0, 0, "Group", &bold)?;
    ws.write_string_with_format(0, 1, "Sample", &bold)?;

    let rows = [
        ("Transition", "Standard → Extended"),
        ("Arrows", "← → ↑ ↓ ↔ ⇒"),
        ("Math", "≤ ≥ ≠ ≈ ∑ √ ∞ ±"),
        ("Symbols", "✓ ✗ ★ ☎ © ® ™ € £ ¥ §"),
        ("Box drawing & shapes", "─ │ ┌ ■ ● ▲"),
        ("Accents", "ä ö ü ß é ñ ç ł"),
        ("Cyrillic", "Привет"),
        ("Greek", "Ελληνικά"),
        ("Japanese", "日本語"),
        ("Korean", "한국어"),
        ("Arabic", "العربية"),
        ("Hebrew", "עברית"),
    ];

    for (i, (group, sample)) in rows.iter().enumerate() {
        let r = i as u32 + 1;
        ws.write_string(r, 0, *group)?;
        ws.write_string(r, 1, *sample)?;
    }

    ws.set_column_width(0, 22)?;
    ws.set_column_width(1, 30)?;
    wb.save(&path)?;
    Ok(())
}
