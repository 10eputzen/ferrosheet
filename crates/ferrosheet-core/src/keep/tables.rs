//! Excel tables ("Format as table"): their range follows inserted and deleted lines, their
//! column names the header cells.

use crate::edit::{LineChange, Lines};

use super::shift::{Area, line};
use super::xml::{self, Node, document};

/// Excel rejects longer column names.
const MAX_NAME: usize = 255;

/// The range (first and last row, first and last column) and name of the table in `text`.
pub(super) struct Table {
    pub rows: (u32, u32),
    pub cols: (u32, u32),
    pub name: String,
    pub text: String,
}

/// The table in the part `text` after `changes` on its sheet. `header` gives the text of a
/// cell, `None` for anything else than text. `steady` says that nothing moved and no sheet
/// was renamed anywhere, so formulas in the part still hold. `None` when the table cannot
/// be kept: Excel calls a file damaged whose table does not match its cells.
pub(super) fn place(
    text: &str,
    changes: &[LineChange],
    steady: bool,
    header: impl Fn(u32, u32) -> Option<String>,
) -> Option<Table> {
    let mut root = xml::element(text)?;
    // others are fed by a database query, whose connection is not kept
    let kind = root.attr("tableType");
    if root.local() != "table" || kind.is_some_and(|t| t != "worksheet") {
        return None;
    }
    let old = Area::parse(&root.attr("ref")?)?;
    let new = old.shift(changes)?;
    let ((top, _), (bottom, _)) = (old.first(), old.last());
    let ((row0, col0), (row1, col1)) = (new.first(), new.last());
    if col1 - col0 != old.last().1 - old.first().1 {
        return None;
    }
    let count = |name: &str, default: u32| match root.attr(name) {
        Some(n) => n.parse::<u32>().ok().filter(|&n| n <= 1),
        None => Some(default),
    };
    let head = count("headerRowCount", 1)?;
    let totals = count("totalsRowCount", 0)?;
    let still = |old, new| line(changes, Lines::Rows, old) == Some(new);
    if (head == 1 && !still(top, row0))
        || (totals == 1 && !still(bottom, row1))
        || row1 - row0 < head + totals
    {
        return None;
    }

    let mut changed = false;
    if new != old {
        changed = true;
        root.set_attr("ref", &new.to_string());
        // the order it was sorted in no longer names the right rows
        root.retain(|n| n.local() != "sortState");
        for filter in root.nodes_mut().filter(|n| n.local() == "autoFilter") {
            let area = Area::parse(&filter.attr("ref")?)?.shift(changes)?;
            filter.set_attr("ref", &area.to_string());
            filter.retain(|n| n.local() != "sortState");
        }
    }
    let columns = root.nodes_mut().find(|n| n.local() == "tableColumns")?;
    if columns.nodes().count() as u64 != u64::from(col1 - col0) + 1 {
        return None;
    }
    let mut renamed = false;
    if head == 1 {
        let mut names = Vec::new();
        for (col, column) in (col0..).zip(columns.nodes_mut()) {
            let name = header(row0, col).filter(|n| !n.is_empty())?;
            if name.chars().count() > MAX_NAME {
                return None;
            }
            if decode(&column.attr("name")?) != name.replace("\r\n", "\n") {
                column.set_attr("name", &encode(&name));
                renamed = true;
            }
            names.push(name.to_lowercase());
        }
        names.sort();
        if names.windows(2).any(|n| n[0] == n[1]) {
            return None;
        }
    }
    // What Excel fills new rows with. The cells keep their formulas without it.
    if renamed || !steady {
        for column in columns.nodes_mut() {
            let before = column.nodes().count();
            column.retain(|n| !matches!(n.local(), "calculatedColumnFormula" | "totalsRowFormula"));
            if column.nodes().count() != before {
                changed = true;
                let custom = |(n, v): &(String, String)| n == "totalsRowFunction" && v == "custom";
                column.attrs.retain(|a| !custom(a));
            }
        }
    }
    Some(Table {
        rows: (row0, row1),
        cols: (col0, col1),
        name: root.attr("displayName").or_else(|| root.attr("name"))?,
        text: if changed || renamed {
            document(&root)
        } else {
            text.to_owned()
        },
    })
}

/// A column name as the cell shows it: line breaks are written as `_x000a_`.
fn decode(name: &str) -> String {
    let mut out = name.replace("_x000d__x000a_", "\n");
    for (code, c) in [("_x000a_", "\n"), ("_x000A_", "\n"), ("_x005f_", "_")] {
        out = out.replace(code, c);
    }
    out
}

fn encode(name: &str) -> String {
    name.replace("_x", "_x005f_x")
        .replace("\r\n", "\n")
        .replace('\n', "_x000a_")
}

/// The list of a sheet's tables, for the relationships `ids`.
pub(super) fn list(ids: Vec<String>) -> Node {
    let mut list = Node {
        name: "tableParts".to_owned(),
        attrs: Vec::new(),
        children: Vec::new(),
    };
    list.set_attr("count", &ids.len().to_string());
    let part = |id| xml::Child::Node(super::refers("tablePart", id));
    list.children.extend(ids.into_iter().map(part));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = r#"<table xmlns="m" id="1" name="T" displayName="T" ref="B2:C6" totalsRowCount="1"><autoFilter ref="B2:C5"/><sortState ref="B3:C5"/><tableColumns count="2"><tableColumn id="1" name="Two_x000a_lines"/><tableColumn id="2" name="Sum" totalsRowFunction="custom"><calculatedColumnFormula>T[Two]*2</calculatedColumnFormula><totalsRowFormula>1</totalsRowFormula></tableColumn></tableColumns></table>"#;

    fn change(lines: Lines, insert: bool, at: u32) -> LineChange {
        LineChange {
            sheet_id: 1,
            lines,
            insert,
            at,
            count: 1,
        }
    }

    fn header(_: u32, col: u32) -> Option<String> {
        Some(["", "Two\nlines", "Sum"][col as usize].into())
    }

    #[test]
    fn an_untouched_table_stays_as_it_is() {
        let t = place(TABLE, &[], true, header).unwrap();
        assert_eq!(t.text, TABLE);
        assert_eq!((t.rows, t.cols, t.name.as_str()), ((1, 5), (1, 2), "T"));
    }

    #[test]
    fn the_range_follows_rows_and_gives_up_on_columns() {
        use Lines::{Cols, Rows};
        let t = place(TABLE, &[change(Rows, true, 3)], false, header).unwrap();
        assert!(t.text.contains(r#"ref="B2:C7" totals"#));
        assert!(t.text.contains(r#"<autoFilter ref="B2:C6"/><tableColumns"#));
        assert!(!t.text.contains("Formula"), "{}", t.text);
        assert!(!t.text.contains("custom"));
        // header or totals row deleted, a column inserted inside
        for c in [
            change(Rows, false, 1),
            change(Rows, false, 5),
            change(Cols, true, 2),
        ] {
            assert!(place(TABLE, &[c], false, header).is_none());
        }
        // nothing but header and totals left
        let all = [change(Rows, false, 2); 3];
        assert!(place(TABLE, &all, false, header).is_none());
    }

    #[test]
    fn columns_are_named_like_their_header_cells() {
        let named = |a: &'static str, b: &'static str| {
            place(TABLE, &[], true, move |_, c| {
                Some(if c == 1 { a } else { b }.into())
            })
        };
        let t = named("New\n_x1", "Sum").unwrap();
        assert!(
            t.text.contains(r#"name="New_x000a__x005f_x1""#),
            "{}",
            t.text
        );
        assert!(!t.text.contains("calculatedColumnFormula"));
        assert!(named("sum", "Sum").is_none());
        assert!(named("", "Sum").is_none());
        // a number or a formula in the header
        assert!(place(TABLE, &[], true, |_, _| None).is_none());
        let query = TABLE.replace(" id=\"1\" name=\"T\"", " tableType=\"queryTable\"");
        assert!(place(&query, &[], true, header).is_none());
    }
}
