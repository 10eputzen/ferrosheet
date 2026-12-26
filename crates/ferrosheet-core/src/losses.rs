//! What saving an `.xlsx` in place would drop. The editing engine writes cells, styles,
//! number formats, merged cells, column widths, row heights, frozen panes, hyperlinks,
//! conditional formatting and names, and ferrosheet adds the rest from the original file
//! ([`crate::keep`]), except for what is listed here.

use std::io::Read;
use std::path::Path;

/// Something in an `.xlsx` that does not survive saving it with ferrosheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Loss {
    Comments,
    /// Drop-down lists and other input rules.
    Validation,
    /// Filter buttons.
    Filter,
    /// Excel tables ("Format as table"); the cells stay, the table goes.
    Tables,
    /// Charts, pictures and shapes.
    Drawings,
    PivotTables,
    /// Protection of sheets against changes.
    Protection,
}

/// What saving the `.xlsx` at `path` loses whatever is edited, in a fixed order. Empty for
/// files that cannot be read. What depends on the edits is up to [`crate::keep`].
pub(crate) fn fixed_losses(path: &Path) -> Vec<Loss> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(mut zip) = zip::ZipArchive::new(std::io::BufReader::new(file)) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut sheets = Vec::new();
    for name in zip.file_names().flatten() {
        let n = name.to_ascii_lowercase();
        // sheets that are only a chart, and pictures inside cells
        if n.starts_with("xl/chartsheets/") || n == "xl/richdata/richvaluerel.xml" {
            found.push(Loss::Drawings);
        } else if n.starts_with("xl/worksheets/") && n.ends_with(".xml") {
            sheets.push(name.into_owned());
        }
    }
    for name in sheets {
        let Ok(mut f) = zip.by_name(&name) else {
            continue;
        };
        let mut xml = String::new();
        if f.read_to_string(&mut xml).is_err() {
            continue;
        }
        // Filters with value lists are written back; conditions (greater than, top 10,
        // colour, date groups) are not.
        if xml.contains("<autoFilter")
            && [
                "<customFilters",
                "<top10",
                "<dynamicFilter",
                "<colorFilter",
                "<iconFilter",
                "<dateGroupItem",
            ]
            .iter()
            .any(|t| xml.contains(t))
        {
            found.push(Loss::Filter);
        }
    }
    found.sort();
    found.dedup();
    found
}
