//! Pivot tables and the data they were built from ("cache").

use crate::edit::LineChange;

use super::shift::{Area, Sheets};
use super::xml::{self, document};

/// The pivot table in the part `text` after `changes` on its sheet, or `None` when lines
/// were inserted or deleted inside it. The inner `None` says that it did not move.
pub(super) fn table(text: &str, changes: &[LineChange]) -> Option<Option<String>> {
    let mut root = xml::element(text)?;
    let place = root.nodes_mut().find(|n| n.local() == "location")?;
    let old = Area::parse(&place.attr("ref")?)?;
    let new = old.shift(changes)?;
    if new == old {
        return Some(None);
    }
    let size = |a: Area| (a.last().0 - a.first().0, a.last().1 - a.first().1);
    if size(old) != size(new) {
        return None;
    }
    place.set_attr("ref", &new.to_string());
    Some(Some(document(&root)))
}

/// The cache definition in the part `text` with the cells it was filled from where they
/// are now; the inner `None` says that they did not move. `None` when the data comes from
/// elsewhere (a database, another file) or from a table that is not kept.
pub(super) fn cache(
    text: &str,
    sheets: &Sheets,
    lost_table: impl Fn(&str) -> bool,
) -> Option<Option<String>> {
    let mut root = xml::element(text)?;
    let source = root.nodes_mut().find(|n| n.local() == "cacheSource")?;
    if source.attr("type").as_deref() != Some("worksheet") {
        return None;
    }
    let cells = source
        .nodes_mut()
        .find(|n| n.local() == "worksheetSource")?;
    if cells.attrs.iter().any(|(n, _)| n.ends_with(":id"))
        || cells.attr("name").is_some_and(|n| lost_table(&n))
    {
        return None;
    }
    let Some(sheet) = cells.attr("sheet") else {
        return Some(None);
    };
    let now = sheets.sheets.iter().find(|(name, _)| *name == sheet);
    // without its data a pivot table still shows what it showed
    let Some((_, Some(now))) = now else {
        return Some(None);
    };
    let mut moved = false;
    if now.name != sheet {
        cells.set_attr("sheet", &now.name);
        moved = true;
    }
    if let Some(old) = cells.attr("ref").and_then(|r| Area::parse(&r))
        && let Some(new) = old.shift(&now.changes)
        && new != old
    {
        cells.set_attr("ref", &new.to_string());
        moved = true;
    }
    Some(moved.then(|| document(&root)))
}

#[cfg(test)]
mod tests {
    use super::super::shift::SheetNow;
    use super::*;
    use crate::edit::{Lines, Move};

    fn insert(at: u32) -> LineChange {
        LineChange {
            sheet_id: 1,
            lines: Lines::Rows,
            insert: true,
            at,
            count: 1,
        }
    }

    #[test]
    fn a_pivot_table_moves_only_as_a_whole() {
        let text = r#"<p><location ref="A3:B9" firstDataRow="1"/></p>"#;
        assert_eq!(table(text, &[]), Some(None));
        let moved = table(text, &[insert(0)]).unwrap().unwrap();
        assert!(moved.contains(r#"ref="A4:B10""#));
        assert_eq!(table(text, &[insert(4)]), None);
    }

    #[test]
    fn the_source_follows_its_sheet() {
        let now = SheetNow::new("New".into(), vec![Move::Lines(insert(2))]);
        let sheets = Sheets {
            sheets: vec![("Data".into(), Some(now)), ("Gone".into(), None)],
        };
        let to = |source: &str| {
            let text = format!("<c><cacheSource type=\"worksheet\">{source}</cacheSource></c>");
            cache(&text, &sheets, |t| t == "Lost")
        };
        let new = to(r#"<worksheetSource ref="A1:B5" sheet="Data"/>"#);
        let new = new.unwrap().unwrap();
        assert!(new.contains(r#"ref="A1:B6" sheet="New""#), "{new}");
        assert_eq!(
            to(r#"<worksheetSource ref="A1" sheet="Gone"/>"#),
            Some(None)
        );
        assert_eq!(to(r#"<worksheetSource name="Kept"/>"#), Some(None));
        assert_eq!(to(r#"<worksheetSource name="Lost"/>"#), None);
        assert_eq!(to(r#"<worksheetSource ref="A1" r:id="rId1"/>"#), None);
        let db = r#"<c><cacheSource type="external"/></c>"#;
        assert_eq!(cache(db, &sheets, |_| false), None);
    }
}
