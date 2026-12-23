//! What saving an `.xlsx` in place would drop. The editing engine writes cells, styles,
//! number formats, merged cells, column widths, row heights, frozen panes, hyperlinks,
//! conditional formatting and names, and ferrosheet adds filters and input rules; the
//! parts listed here are neither read nor written.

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
        let loss = if n.starts_with("xl/comments") || n.starts_with("xl/threadedcomments/") {
            Some(Loss::Comments)
        } else if n.starts_with("xl/tables/") {
            Some(Loss::Tables)
        } else if n.starts_with("xl/charts/")
            || n.starts_with("xl/media/")
            || (n.starts_with("xl/drawings/") && n.ends_with(".xml"))
        {
            Some(Loss::Drawings)
        } else if n.starts_with("xl/pivottables/") {
            Some(Loss::PivotTables)
        } else {
            if n.starts_with("xl/worksheets/") && n.ends_with(".xml") {
                sheets.push(name.into_owned());
            }
            None
        };
        found.extend(loss);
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
