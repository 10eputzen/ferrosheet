//! Where cells went: references in carried-over parts follow inserted and deleted rows
//! and columns, renamed and deleted sheets.

use std::sync::LazyLock;

use regex::Regex;

use crate::column_name;
use crate::edit::{LineChange, Lines, Move};
use crate::filter::shift_range;
use crate::formula::{MAX_COL, MAX_ROW, is_word};

/// A sheet of the original file as it is now; `None` when it was deleted.
pub(super) type Now = Option<SheetNow>;

#[derive(Clone, Debug)]
pub(super) struct SheetNow {
    pub name: String,
    /// Rows and columns inserted or deleted since the file was opened, in order.
    pub changes: Vec<LineChange>,
    /// The same and the sorts in between: only cells follow these, not ranges.
    pub moves: Vec<Move>,
}

impl SheetNow {
    pub fn new(name: String, moves: Vec<Move>) -> SheetNow {
        let changes = moves
            .iter()
            .filter_map(|m| match m {
                Move::Lines(c) => Some(*c),
                Move::Sorted(_) => None,
            })
            .collect();
        SheetNow {
            name,
            changes,
            moves,
        }
    }
}

/// Where the cell at (row, column) is after `moves`; `None` when it was deleted.
pub(super) fn cell(moves: &[Move], at: (u32, u32)) -> Option<(u32, u32)> {
    moves.iter().try_fold(at, |(row, col), m| match m {
        Move::Lines(c) => {
            let c = std::slice::from_ref(c);
            Some((line(c, Lines::Rows, row)?, line(c, Lines::Cols, col)?))
        }
        Move::Sorted(s) => {
            let to = row.checked_sub(s.first).and_then(|r| s.to.get(r as usize));
            match to {
                Some(&to) if (s.cols.0..=s.cols.1).contains(&col) => Some((s.first + to, col)),
                _ => Some((row, col)),
            }
        }
    })
}

/// The sheets of the original file: name there and state now.
pub(super) struct Sheets {
    pub sheets: Vec<(String, Now)>,
}

/// Position of line `n` after `changes`; `None` when it was deleted.
pub(super) fn line(changes: &[LineChange], lines: Lines, n: u32) -> Option<u32> {
    span(changes, lines, n, n).map(|(n, _)| n)
}

/// Where line `n` is after `changes`, or the line that took its place when it was deleted,
/// and whether it was.
pub(super) fn line_or_next(changes: &[LineChange], lines: Lines, n: u32) -> (u32, bool) {
    let of = changes.iter().filter(|c| c.lines == lines);
    of.fold((n, false), |(n, gone), c| {
        if n < c.at {
            (n, gone)
        } else if c.insert {
            (n.saturating_add(c.count), gone)
        } else if n - c.at < c.count {
            (c.at, true)
        } else {
            (n - c.count, gone)
        }
    })
}

/// The lines `lo..=hi` after `changes`; `None` when none is left.
fn span(changes: &[LineChange], lines: Lines, lo: u32, hi: u32) -> Option<(u32, u32)> {
    let max = match lines {
        Lines::Rows => MAX_ROW,
        Lines::Cols => MAX_COL,
    } - 1;
    let mut at = (lo, hi);
    for c in changes.iter().filter(|c| c.lines == lines) {
        let (lo, hi) = shift_range(at.0, at.1, c.insert, c.at, c.count)?;
        if lo > max {
            return None;
        }
        at = (lo, hi.min(max));
    }
    Some(at)
}

/// The line that is at `n` now, as it was numbered before `changes`.
fn line_before(changes: &[LineChange], lines: Lines, n: u32) -> u32 {
    changes
        .iter()
        .rev()
        .filter(|c| c.lines == lines)
        .fold(n, |n, c| match (n >= c.at, c.insert) {
            (false, _) => n,
            (true, true) => n.saturating_sub(c.count).max(c.at),
            (true, false) => n.saturating_add(c.count),
        })
}

/// One line of a reference and whether it is absolute (`$`).
type Line = (u32, bool);

/// `B2`, `$B$2:C9`, `B:C` or `2:9`: the columns and rows it names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Area {
    cols: Option<(Line, Line)>,
    rows: Option<(Line, Line)>,
    /// Written as one cell.
    single: bool,
}

/// The two in ascending order.
fn pair(a: Line, b: Line) -> (Line, Line) {
    if a.0 <= b.0 { (a, b) } else { (b, a) }
}

static AREA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:(\$?)([A-Za-z]{1,3})(\$?)([0-9]{1,7})(?::(\$?)([A-Za-z]{1,3})(\$?)([0-9]{1,7}))?",
        r"|(\$?)([A-Za-z]{1,3}):(\$?)([A-Za-z]{1,3})",
        r"|(\$?)([0-9]{1,7}):(\$?)([0-9]{1,7}))"
    ))
    .expect("valid regex")
});

impl Area {
    /// The reference `text` starts with and its length.
    fn read(text: &str) -> Option<(Area, usize)> {
        let c = AREA.captures(text)?;
        let line = |abs: usize, n: usize| -> Option<Line> {
            let s = c.get(n)?.as_str();
            let (n, max) = if s.as_bytes()[0].is_ascii_digit() {
                (s.parse::<u32>().ok()?, MAX_ROW)
            } else {
                let col = s.bytes().fold(0, |n, b| {
                    n * 26 + u32::from(b.to_ascii_uppercase() - b'A') + 1
                });
                (col, MAX_COL)
            };
            let n = n.checked_sub(1).filter(|&n| n < max)?;
            Some((n, !c[abs].is_empty()))
        };
        let area = if c.get(10).is_some() {
            Area {
                cols: Some(pair(line(9, 10)?, line(11, 12)?)),
                rows: None,
                single: false,
            }
        } else if c.get(14).is_some() {
            Area {
                cols: None,
                rows: Some(pair(line(13, 14)?, line(15, 16)?)),
                single: false,
            }
        } else {
            let (col, row) = (line(1, 2)?, line(3, 4)?);
            let single = c.get(6).is_none();
            let (col1, row1) = if single {
                (col, row)
            } else {
                (line(5, 6)?, line(7, 8)?)
            };
            Area {
                cols: Some(pair(col, col1)),
                rows: Some(pair(row, row1)),
                single,
            }
        };
        Some((area, c[0].len()))
    }

    pub fn parse(text: &str) -> Option<Area> {
        let (area, len) = Area::read(text)?;
        (len == text.len()).then_some(area)
    }

    /// Bottom-right cell (row, column).
    pub fn last(&self) -> (u32, u32) {
        (
            self.rows.map_or(MAX_ROW - 1, |r| r.1.0),
            self.cols.map_or(MAX_COL - 1, |c| c.1.0),
        )
    }

    /// Top-left cell (row, column).
    pub fn first(&self) -> (u32, u32) {
        (
            self.rows.map_or(0, |r| r.0.0),
            self.cols.map_or(0, |c| c.0.0),
        )
    }

    /// Moves the relative lines by this many rows and columns.
    fn rebase(self, by: (i64, i64)) -> Option<Area> {
        let add = |p: Option<(Line, Line)>, by: i64, max: u32| -> Option<Option<(Line, Line)>> {
            let Some((a, b)) = p else { return Some(None) };
            let one = |(n, abs): Line| -> Option<Line> {
                let n = if abs { i64::from(n) } else { i64::from(n) + by };
                u32::try_from(n).ok().filter(|&n| n < max).map(|n| (n, abs))
            };
            Some(Some(pair(one(a)?, one(b)?)))
        };
        Some(Area {
            cols: add(self.cols, by.1, MAX_COL)?,
            rows: add(self.rows, by.0, MAX_ROW)?,
            ..self
        })
    }

    pub fn shift(self, changes: &[LineChange]) -> Option<Area> {
        let go = |p: Option<(Line, Line)>, lines| -> Option<Option<(Line, Line)>> {
            let Some((a, b)) = p else { return Some(None) };
            let (lo, hi) = span(changes, lines, a.0, b.0)?;
            Some(Some(((lo, a.1), (hi, b.1))))
        };
        Some(Area {
            cols: go(self.cols, Lines::Cols)?,
            rows: go(self.rows, Lines::Rows)?,
            ..self
        })
    }
}

impl std::fmt::Display for Area {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let end = |second: bool| {
            let mut s = String::new();
            let dollar = |abs| if abs { "$" } else { "" };
            if let Some((a, b)) = self.cols {
                let (n, abs) = if second { b } else { a };
                s += &format!("{}{}", dollar(abs), column_name(n));
            }
            if let Some((a, b)) = self.rows {
                let (n, abs) = if second { b } else { a };
                s += &format!("{}{}", dollar(abs), n + 1);
            }
            s
        };
        f.write_str(&end(false))?;
        if !self.single {
            write!(f, ":{}", end(true))?;
        }
        Ok(())
    }
}

/// The areas of an `sqref` and where they are now.
pub(super) struct Sqref {
    /// Empty when all its cells were deleted.
    pub text: String,
    /// How far the cell its relative references count from moved within the original
    /// sheet (rows, columns): not zero when the first lines were deleted.
    pub rebase: (i64, i64),
}

/// `None` when `text` is no list of areas.
pub(super) fn sqref(text: &str, changes: &[LineChange]) -> Option<Sqref> {
    if changes.is_empty() {
        return Some(Sqref {
            text: text.to_owned(),
            rebase: (0, 0),
        });
    }
    let old: Vec<Area> = text
        .split_whitespace()
        .map(Area::parse)
        .collect::<Option<_>>()?;
    let new: Vec<Area> = old.iter().filter_map(|a| a.shift(changes)).collect();
    let corner = |areas: &[Area]| {
        let cells = || areas.iter().map(Area::first);
        let row = cells().map(|c| c.0).min().unwrap_or(0);
        (row, cells().map(|c| c.1).min().unwrap_or(0))
    };
    let (row, col) = corner(&old);
    let (row1, col1) = corner(&new);
    let by = |lines, old: u32, new| i64::from(line_before(changes, lines, new)) - i64::from(old);
    Some(Sqref {
        rebase: (by(Lines::Rows, row, row1), by(Lines::Cols, col, col1)),
        text: new
            .iter()
            .map(Area::to_string)
            .collect::<Vec<_>>()
            .join(" "),
    })
}

static SHEET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:'((?:[^']|'')+)'|([\w.]+))!").expect("valid regex"));

/// `formula` (of sheet `home`) with its references where the cells are now; those to
/// deleted cells become `#REF!`. `None` when it points into another file, whose link
/// saving drops.
pub(super) fn formula(
    formula: &str,
    home: usize,
    sheets: &Sheets,
    rebase: (i64, i64),
) -> Option<String> {
    let mut out = String::with_capacity(formula.len());
    let mut rest = formula;
    let mut before = None;
    while let Some(c) = rest.chars().next() {
        let mut take = c.len_utf8();
        if c == '"' {
            take = rest[1..].find('"').map_or(rest.len(), |p| p + 2);
        } else if c == '[' {
            return None;
        } else if before.is_none_or(|b| !is_word(b)) && (is_word(c) || c == '\'') {
            let sheet = SHEET.captures(rest);
            let skip = sheet.as_ref().map_or(0, |s| s[0].len());
            let name = sheet.map(|s| {
                s.get(1)
                    .map_or_else(|| s[2].to_owned(), |q| q.as_str().replace("''", "'"))
            });
            if name.as_ref().is_some_and(|n| n.contains('[')) {
                return None;
            }
            let after = &rest[skip..];
            let area = Area::read(after).filter(|(_, len)| {
                let next = after[*len..].chars().next();
                !next.is_some_and(|c| is_word(c) || c == '(' || c == '!')
            });
            match area {
                Some((area, len)) => {
                    out += &reference(&rest[..skip + len], name, area, home, sheets, rebase);
                    rest = &after[len..];
                    before = Some('0');
                    continue;
                }
                None if skip > 0 => take = skip,
                None if c == '\'' => {}
                // a function, name or number: skip the whole word
                None => take = rest.find(|c| !is_word(c)).unwrap_or(rest.len()),
            }
        }
        out.push_str(&rest[..take]);
        before = rest[..take].chars().next_back();
        rest = &rest[take..];
    }
    Some(out)
}

fn reference(
    text: &str,
    name: Option<String>,
    area: Area,
    home: usize,
    sheets: &Sheets,
    rebase: (i64, i64),
) -> String {
    let at = match &name {
        None => Some(home),
        Some(n) => sheets
            .sheets
            .iter()
            .position(|(s, _)| s.to_lowercase() == n.to_lowercase()),
    };
    // a sheet that never existed: leave it as it is
    let Some((old_name, now)) = at.and_then(|i| sheets.sheets.get(i)) else {
        return text.to_owned();
    };
    let Some(now) = now else {
        return "#REF!".into();
    };
    let moved = area.rebase(rebase).and_then(|a| a.shift(&now.changes));
    let Some(moved) = moved else {
        return "#REF!".into();
    };
    if moved == area && (name.is_none() || now.name == *old_name) {
        return text.to_owned();
    }
    match name {
        None => moved.to_string(),
        Some(_) => format!("'{}'!{moved}", now.name.replace('\'', "''")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(lines: Lines, insert: bool, at: u32, count: u32) -> LineChange {
        LineChange {
            sheet_id: 1,
            lines,
            insert,
            at,
            count,
        }
    }

    fn now(name: &str, changes: &[LineChange]) -> Now {
        let moves = changes.iter().copied().map(Move::Lines).collect();
        Some(SheetNow::new(name.into(), moves))
    }

    #[test]
    fn areas_follow_inserted_and_deleted_lines() {
        use Lines::{Cols, Rows};
        let to = |s: &str, c: &[LineChange]| sqref(s, c).unwrap().text;
        assert_eq!(to("A2:A5", &[change(Rows, true, 1, 2)]), "A4:A7");
        assert_eq!(to("A2:A5", &[change(Rows, true, 3, 1)]), "A2:A6");
        assert_eq!(to("A2:A5 C9", &[change(Rows, false, 1, 4)]), "C5");
        assert_eq!(to("A2:A5", &[change(Rows, false, 0, 9)]), "");
        assert_eq!(to("A2:B5", &[change(Cols, false, 0, 1)]), "A2:A5");
        // whole columns do not grow past the last row, nor care about rows
        let all = "A1:A1048576";
        assert_eq!(to(all, &[change(Rows, true, 3, 5)]), all);
        assert_eq!(to("B:B", &[change(Rows, true, 0, 5)]), "B:B");
        assert_eq!(to("B:B", &[change(Cols, true, 0, 1)]), "C:C");
        assert_eq!(to("3:4", &[change(Rows, false, 0, 1)]), "2:3");
        // an insertion and its deletion cancel out
        let both = [change(Rows, true, 1, 2), change(Rows, false, 1, 2)];
        assert_eq!(to("A2:A5", &both), "A2:A5");
        assert!(sqref("nonsense", &both).is_none());
        assert_eq!(to("nonsense", &[]), "nonsense");
    }

    #[test]
    fn formulas_follow_their_cells_and_sheets() {
        use Lines::Rows;
        let sheets = Sheets {
            sheets: vec![
                ("Data".into(), now("Data", &[change(Rows, true, 0, 1)])),
                ("My list".into(), now("It's", &[change(Rows, false, 1, 1)])),
                ("Gone".into(), None),
            ],
        };
        let f = |s: &str| formula(s, 0, &sheets, (0, 0));
        assert_eq!(f("$A$1:A9").as_deref(), Some("$A$2:A10"));
        assert_eq!(
            f(r#"IF(LOG10(A1)>1,"A1",my.A1)&'My list'!B3"#).as_deref(),
            Some(r#"IF(LOG10(A2)>1,"A1",my.A1)&'It''s'!B2"#)
        );
        assert_eq!(f("'My list'!$B$2").as_deref(), Some("#REF!"));
        assert_eq!(f("Gone!A1+data!A1").as_deref(), Some("#REF!+'Data'!A2"));
        assert_eq!(
            f("Other!A1&\"ä\"\"A1\"").as_deref(),
            Some("Other!A1&\"ä\"\"A1\"")
        );
        assert_eq!(f("[1]Data!A1"), None);
        assert_eq!(f("'[1]My list'!A1"), None);
        assert_eq!(
            formula("$A1:B$2", 1, &sheets, (4, 0)).as_deref(),
            Some("$A$2:B4")
        );
        assert_eq!(formula("$A1", 1, &sheets, (4, 0)).as_deref(), Some("$A4"));
    }

    #[test]
    fn relative_references_count_from_the_first_cell_left() {
        // A2:A5 loses its first two rows: the first cell left was A4.
        let s = sqref("A2:A5", &[change(Lines::Rows, false, 1, 2)]).unwrap();
        assert_eq!((s.text.as_str(), s.rebase), ("A2:A3", (2, 0)));
        // rows inserted above move everything alike
        let s = sqref("A2:A5", &[change(Lines::Rows, true, 0, 2)]).unwrap();
        assert_eq!((s.text.as_str(), s.rebase), ("A4:A7", (0, 0)));
    }
}
