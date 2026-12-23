//! Notes and threaded comments: the texts and the boxes ("shapes") they are shown in
//! move with their cells.

use crate::edit::Move;

use super::shift::cell;
use super::xml::{self, Node};

/// The texts of the notes (`comments`) or threads (`ThreadedComments`) in `text` at the
/// cells they belong to now. `None` when the part cannot be read.
pub(super) fn texts(text: &str, moves: &[Move]) -> Option<(String, bool)> {
    let mut root = xml::element(text)?;
    let mut any = false;
    if root.local() == "comments" {
        for list in root.nodes_mut().filter(|n| n.local() == "commentList") {
            any |= place(list, "comment", moves)?;
        }
    } else {
        any = place(&mut root, "threadedComment", moves)?;
    }
    Some((document(&root), any))
}

/// Moves the elements `name` in `list` with the cell in their `ref`, or removes them with
/// it. Whether any is left; `None` when one has no cell.
fn place(list: &mut Node, name: &str, moves: &[Move]) -> Option<bool> {
    let mut readable = true;
    let mut any = false;
    list.retain(|n| {
        if n.local() != name {
            return true;
        }
        let at = n.attr("ref").and_then(|r| crate::parse_reference(&r));
        let Some((None, at, _)) = at else {
            readable = false;
            return true;
        };
        let Some((row, col)) = cell(moves, (at.row, at.col)) else {
            return false;
        };
        n.set_attr("ref", &crate::cell_address(row, col));
        any = true;
        true
    });
    readable.then_some(any)
}

/// The boxes of the notes in the VML drawing `text`, at the cells they belong to now.
/// Everything else in it (buttons, embedded objects) is dropped, as its other half is.
/// `None` when the part cannot be read.
pub(super) fn shapes(text: &str, moves: &[Move]) -> Option<String> {
    let mut root = xml::element(text)?;
    let mut readable = true;
    root.retain(|shape| {
        let Some(data) = shape.nodes_mut().find(|n| n.local() == "ClientData") else {
            // `shapetype`, `shapelayout`
            return shape.local() != "shape";
        };
        if data.attr("ObjectType").as_deref() != Some("Note") {
            return false;
        }
        let number = |name: &str| {
            let n = data.nodes().find(|n| n.local() == name)?;
            n.text().trim().parse::<u32>().ok()
        };
        let (Some(row), Some(col)) = (number("Row"), number("Column")) else {
            readable = false;
            return false;
        };
        let Some((row1, col1)) = cell(moves, (row, col)) else {
            return false;
        };
        for n in data.nodes_mut() {
            match n.local() {
                "Row" if row != row1 => n.set_text(&row1.to_string()),
                "Column" if col != col1 => n.set_text(&col1.to_string()),
                "Anchor" if (row, col) != (row1, col1) => {
                    let by = |a: u32, b: u32| i64::from(b) - i64::from(a);
                    if let Some(a) = anchor(&n.text(), by(row, row1), by(col, col1)) {
                        n.set_text(&a);
                    }
                }
                _ => {}
            }
        }
        true
    });
    readable.then(|| {
        let mut out = String::new();
        root.write(&mut out);
        out
    })
}

/// A box position: left column, offset, top row, offset, right column, offset, bottom
/// row, offset.
fn anchor(text: &str, rows: i64, cols: i64) -> Option<String> {
    let old: Vec<i64> = text
        .split(',')
        .map(|n| n.trim().parse().ok())
        .collect::<Option<_>>()?;
    let [c0, dx0, r0, dy0, c1, dx1, r1, dy1] = old[..] else {
        return None;
    };
    // a box near the edge keeps its size
    let (rows, cols) = (rows.max(-r0), cols.max(-c0));
    Some(format!(
        "{}, {dx0}, {}, {dy0}, {}, {dx1}, {}, {dy1}",
        c0.saturating_add(cols),
        r0.saturating_add(rows),
        c1.saturating_add(cols),
        r1.saturating_add(rows)
    ))
}

fn document(root: &Node) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    root.write(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{LineChange, Lines};

    fn insert(at: u32) -> Move {
        Move::Lines(LineChange {
            sheet_id: 1,
            lines: Lines::Rows,
            insert: true,
            at,
            count: 2,
        })
    }

    #[test]
    fn boxes_move_with_their_cell_and_buttons_go() {
        let vml = r#"<xml xmlns:v="v" xmlns:x="x"><v:shapetype id="t"/><v:shape id="a"><x:ClientData ObjectType="Note"><x:Anchor>1, 15, 0, 2, 3, 30, 4, 1</x:Anchor><x:Row>1</x:Row><x:Column>0</x:Column></x:ClientData></v:shape><v:shape id="b"><x:ClientData ObjectType="Button"/></v:shape></xml>"#;
        let out = shapes(vml, &[insert(0)]).unwrap();
        assert_eq!(
            out,
            r#"<xml xmlns:v="v" xmlns:x="x"><v:shapetype id="t"/><v:shape id="a"><x:ClientData ObjectType="Note"><x:Anchor>1, 15, 2, 2, 3, 30, 6, 1</x:Anchor><x:Row>3</x:Row><x:Column>0</x:Column></x:ClientData></v:shape></xml>"#
        );
        assert!(shapes("<xml><br></xml>", &[]).is_none());
        // two rows up, but only one is left above it
        assert_eq!(
            anchor("1, 0, 1, 0, 2, 0, 5, 0", -2, 0).as_deref(),
            Some("1, 0, 0, 0, 2, 0, 4, 0")
        );
    }

    #[test]
    fn threads_and_their_replies_move_together() {
        let xml = r#"<ThreadedComments xmlns="t"><threadedComment ref="B2" id="1"><text>q</text></threadedComment><threadedComment ref="B2" id="2" parentId="1"/></ThreadedComments>"#;
        let (out, any) = texts(xml, &[insert(1)]).unwrap();
        assert!(any);
        assert_eq!(out.matches(r#"ref="B4""#).count(), 2);
        assert!(
            texts(
                r#"<ThreadedComments><threadedComment/></ThreadedComments>"#,
                &[]
            )
            .is_none()
        );
    }
}
