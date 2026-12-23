//! Charts, pictures and shapes: they follow the cells they are anchored to, charts the
//! cells they show.

use crate::edit::{LineChange, Lines};

use super::shift::{self, Sheets};
use super::xml::{self, Node, document};

/// What became of a drawing.
pub(super) struct Placed {
    /// `None`: it is as it was.
    pub text: Option<String>,
    /// Something in it cannot be kept.
    pub lost: bool,
}

/// The drawing in the part `text` of the sheet `home`. `None` when it cannot be read or
/// points into another file.
pub(super) fn drawing(
    text: &str,
    changes: &[LineChange],
    home: usize,
    sheets: &Sheets,
) -> Option<Placed> {
    let mut root = xml::element(text)?;
    let before = root.clone();
    let mut lost = false;
    root.retain(|n| {
        // slicers, buttons and embedded objects: their other half is not kept
        let foreign = contains(n, &["slicer", "timeslicer", "compatExt"]);
        lost |= foreign;
        !foreign
    });
    anchors(&mut root, changes);
    links(&mut root, home, sheets)?;
    Some(Placed {
        text: (root != before).then(|| document(&root)),
        lost,
    })
}

fn contains(node: &Node, names: &[&str]) -> bool {
    names.contains(&node.local()) || node.nodes().any(|n| contains(n, names))
}

/// Moves the corners of everything anchored to cells.
fn anchors(node: &mut Node, changes: &[LineChange]) {
    if changes.is_empty() {
        return;
    }
    let kind = node.local().to_owned();
    if !matches!(kind.as_str(), "twoCellAnchor" | "oneCellAnchor") {
        node.nodes_mut().for_each(|n| anchors(n, changes));
        return;
    }
    let edit = node.attr("editAs");
    if edit.as_deref() == Some("absolute") {
        return;
    }
    for lines in [Lines::Rows, Lines::Cols] {
        let (at, offset) = match lines {
            Lines::Rows => ("row", "rowOff"),
            Lines::Cols => ("col", "colOff"),
        };
        let corner = |node: &Node, name: &str| -> Option<u32> {
            let corner = node.nodes().find(|n| n.local() == name)?;
            let line = corner.nodes().find(|n| n.local() == at)?;
            line.text().trim().parse().ok()
        };
        let Some(from) = corner(node, "from") else {
            continue;
        };
        let to = corner(node, "to").unwrap_or(from);
        let (from1, gone) = shift::line_or_next(changes, lines, from);
        let (to1, to_gone) = if edit.as_deref() == Some("oneCell") {
            // moves, but keeps its size
            (from1.saturating_add(to.saturating_sub(from)), false)
        } else {
            shift::line_or_next(changes, lines, to)
        };
        for (name, new, gone) in [("from", from1, gone), ("to", to1, to_gone)] {
            for corner in node.nodes_mut().filter(|n| n.local() == name) {
                for n in corner.nodes_mut() {
                    if n.local() == at {
                        n.set_text(&new.to_string());
                    } else if n.local() == offset && gone {
                        n.set_text("0");
                    }
                }
            }
        }
    }
}

/// Moves the cells whose text shapes show.
fn links(node: &mut Node, home: usize, sheets: &Sheets) -> Option<()> {
    if let Some(old) = node.attr("textlink").filter(|l| !l.is_empty()) {
        let new = shift::formula(&old, home, sheets, (0, 0))?;
        if new != old {
            node.set_attr("textlink", &new);
        }
    }
    node.nodes_mut().try_for_each(|n| links(n, home, sheets))
}

/// The chart in the part `text`. `pivots` says that it may stay tied to a pivot table.
/// The inner `None` says
/// that it is as it was, the outer one that it cannot be read or shows cells of another file.
pub(super) fn chart(
    text: &str,
    home: usize,
    sheets: &Sheets,
    pivots: bool,
) -> Option<Option<String>> {
    let mut root = xml::element(text)?;
    let before = root.clone();
    if !pivots {
        root.retain(|n| n.local() != "pivotSource");
    }
    formulas(&mut root, home, sheets)?;
    Some((root != before).then(|| document(&root)))
}

fn formulas(node: &mut Node, home: usize, sheets: &Sheets) -> Option<()> {
    if node.local() != "f" || node.nodes().next().is_some() {
        return node.nodes_mut().try_for_each(|n| formulas(n, home, sheets));
    }
    let old = node.text();
    // `[0]!Name` is a name in the file itself
    if !old.starts_with("[0]!") {
        let new = shift::formula(&old, home, sheets, (0, 0))?;
        if new != old {
            node.set_text(&new);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::super::shift::SheetNow;
    use super::*;
    use crate::edit::Move;

    fn change(lines: Lines, insert: bool, at: u32, count: u32) -> LineChange {
        LineChange {
            sheet_id: 1,
            lines,
            insert,
            at,
            count,
        }
    }

    fn sheets(name: &str, changes: &[LineChange]) -> Sheets {
        let moves = changes.iter().copied().map(Move::Lines).collect();
        Sheets {
            sheets: vec![("Data".into(), Some(SheetNow::new(name.into(), moves)))],
        }
    }

    fn picture(edit: &str) -> String {
        format!(
            r#"<d:wsDr xmlns:d="d"><d:twoCellAnchor{edit}><d:from><d:col>1</d:col><d:colOff>5</d:colOff><d:row>4</d:row><d:rowOff>6</d:rowOff></d:from><d:to><d:col>3</d:col><d:colOff>7</d:colOff><d:row>9</d:row><d:rowOff>8</d:rowOff></d:to><d:sp textlink="Data!$A$5"/></d:twoCellAnchor></d:wsDr>"#
        )
    }

    /// Row and offset of both corners after `changes`.
    fn rows(edit: &str, changes: &[LineChange]) -> [String; 4] {
        let text = picture(edit);
        let p = drawing(&text, changes, 0, &sheets("Data", changes)).unwrap();
        let root = xml::element(p.text.as_ref().unwrap_or(&text)).unwrap();
        let anchor = root.nodes().next().unwrap();
        let get = |corner: usize, i: usize| {
            let corner = anchor.nodes().nth(corner).unwrap();
            corner.nodes().nth(i).unwrap().text()
        };
        [get(0, 2), get(0, 3), get(1, 2), get(1, 3)]
    }

    #[test]
    fn pictures_follow_their_cells() {
        use Lines::Rows;
        assert_eq!(rows("", &[]), ["4", "6", "9", "8"]);
        assert_eq!(rows("", &[change(Rows, true, 0, 2)]), ["6", "6", "11", "8"]);
        assert_eq!(rows("", &[change(Rows, true, 6, 2)]), ["4", "6", "11", "8"]);
        assert_eq!(rows("", &[change(Rows, false, 3, 3)]), ["3", "0", "6", "8"]);
        let one = r#" editAs="oneCell""#;
        assert_eq!(rows(one, &[change(Rows, true, 6, 2)]), ["4", "6", "9", "8"]);
        assert_eq!(
            rows(one, &[change(Rows, true, 0, 2)]),
            ["6", "6", "11", "8"]
        );
        let fixed = r#" editAs="absolute""#;
        assert_eq!(
            rows(fixed, &[change(Rows, true, 0, 2)]),
            ["4", "6", "9", "8"]
        );
    }

    #[test]
    fn slicers_go_and_the_rest_stays() {
        let text = r#"<d:wsDr xmlns:d="d"><d:twoCellAnchor><s:slicer xmlns:s="s"/></d:twoCellAnchor><d:absoluteAnchor/></d:wsDr>"#;
        let p = drawing(text, &[], 0, &sheets("Data", &[])).unwrap();
        assert!(p.lost);
        let text = p.text.unwrap();
        assert!(text.ends_with(r#"<d:wsDr xmlns:d="d"><d:absoluteAnchor/></d:wsDr>"#));
    }

    #[test]
    fn charts_follow_their_data() {
        let text = |f: &str| {
            format!(
                r#"<c:chartSpace xmlns:c="c"><c:pivotSource/><c:chart><c:f>{f}</c:f></c:chart></c:chartSpace>"#
            )
        };
        let changes = [change(Lines::Rows, true, 0, 1)];
        let to = |f: &str, name: &str, changes: &[LineChange]| {
            chart(&text(f), 0, &sheets(name, changes), true)
        };
        assert_eq!(to("Data!$A$1:$A$3", "Data", &[]), Some(None));
        let new = to("Data!$A$1:$A$3", "New", &changes).unwrap().unwrap();
        assert!(new.contains("<c:f>'New'!$A$2:$A$4</c:f>"), "{new}");
        assert_eq!(to("[0]!Sales", "Data", &[]), Some(None));
        assert_eq!(to("[1]Data!$A$1", "Data", &[]), None);
        let free = chart(&text("Data!$A$1"), 0, &sheets("Data", &[]), false).unwrap();
        assert!(!free.unwrap().contains("pivotSource"));
    }
}
