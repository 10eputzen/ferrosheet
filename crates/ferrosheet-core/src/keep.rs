//! Carrying over what the editing engine drops: it neither reads nor writes input rules
//! (drop-down lists), comments, sparklines and print settings. They are read from the original
//! file when editing starts and added to every file saved from it.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

mod comments;
mod parts;
mod shift;
mod xml;

use crate::Loss;
use crate::edit::{LineChange, Lines, Move};
use crate::package::{read_part, rewrite};
use parts::{Parts, Rel, rels_path};
use shift::{SheetNow, Sheets};
use xml::Node;

const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// How the relationship types of comments and what belongs to them end.
const COMMENTS: &str = "/comments";
const THREADS: &str = "/threadedComment";
const VML: &str = "/vmlDrawing";
const PERSONS: &str = "/person";

/// The elements of a worksheet in the order the schema wants them.
const ORDER: [&str; 39] = [
    "sheetPr",
    "dimension",
    "sheetViews",
    "sheetFormatPr",
    "cols",
    "sheetData",
    "sheetCalcPr",
    "sheetProtection",
    "protectedRanges",
    "scenarios",
    "autoFilter",
    "sortState",
    "dataConsolidate",
    "customSheetViews",
    "mergeCells",
    "phoneticPr",
    "conditionalFormatting",
    "dataValidations",
    "hyperlinks",
    "printOptions",
    "pageMargins",
    "pageSetup",
    "headerFooter",
    "rowBreaks",
    "colBreaks",
    "customProperties",
    "cellWatches",
    "ignoredErrors",
    "smartTags",
    "drawing",
    "legacyDrawing",
    "legacyDrawingHF",
    "drawingHF",
    "picture",
    "oleObjects",
    "controls",
    "webPublishItems",
    "tableParts",
    "extLst",
];

/// Extensions carried over: input rules that point to another sheet, and sparklines.
const EXTENSIONS: [&str; 2] = [
    "{CCE6A557-97BC-4B89-ADB6-D9C93CAAB3DF}",
    "{05C60535-1F16-4FD2-B633-F4F36F0B64E0}",
];

/// More than this much text in one sheet part is not looked into.
const MAX_PART: u64 = 2 << 30;

/// What the original file has beyond the editing model.
#[derive(Default)]
pub(crate) struct Original {
    sheets: Vec<OriginalSheet>,
    /// Parts the sheets refer to.
    parts: Parts,
    /// The people who wrote threaded comments.
    persons: Vec<Rel>,
    /// Lost whatever is edited.
    lost: Vec<Loss>,
}

#[derive(Default)]
struct OriginalSheet {
    name: String,
    /// The engine's id for it.
    id: u32,
    /// Elements to add, ready to stand in another document.
    elements: Vec<Node>,
    /// `ext` elements to add to the `extLst`.
    extensions: Vec<Node>,
    /// Has input rules that could not be read.
    unreadable: bool,
    /// Notes, threaded comments and the drawing with the boxes of the notes.
    comments: Vec<Rel>,
    /// Has comments that could not be read.
    comments_lost: bool,
}

/// Where the sheets of the original file are now.
pub(crate) struct Placed {
    /// Position of each sheet in the file being saved.
    at: Vec<Option<usize>>,
    sheets: Sheets,
}

/// What one sheet of the original file adds to the saved one.
#[derive(Default)]
struct Additions {
    elements: Vec<Node>,
    extensions: Vec<Node>,
    /// Relationships of the sheet.
    rels: Vec<Rel>,
    /// Parts to add, with their text where it changed.
    parts: BTreeMap<String, Option<Vec<u8>>>,
    lost: Vec<Loss>,
}

impl Additions {
    fn is_empty(&self) -> bool {
        self.elements.is_empty() && self.extensions.is_empty() && self.rels.is_empty()
    }

    /// Adds the part `rel` points to and all it needs. Returns the id the sheet can refer
    /// to it by.
    fn part(&mut self, rel: &Rel, parts: &Parts, text: Option<String>) -> String {
        for path in parts.with_needs(&rel.target) {
            self.parts.entry(path).or_insert(None);
        }
        if let Some(text) = text {
            self.parts
                .insert(rel.target.clone(), Some(text.into_bytes()));
        }
        // not to clash with the engine's own `rId1`, `rId2`, …
        let id = format!("rIdKept{}", self.rels.len() + 1);
        self.rels.push(Rel {
            id: id.clone(),
            ..rel.clone()
        });
        id
    }
}

/// An element such as `<drawing r:id="…"/>`.
fn refers(name: &str, id: String) -> Node {
    // the prefix is declared by the engine on the sheet
    Node {
        name: name.to_owned(),
        attrs: vec![("r:id".to_owned(), id)],
        children: Vec::new(),
    }
}

impl Original {
    /// Reads the `.xlsx` at `path`; `sheets` are the names and ids the engine gave them.
    pub fn read(path: &Path, sheets: &[(String, u32)]) -> Option<Original> {
        let (mut zip, parts) = crate::frozen::sheet_parts(path)?;
        let names = sheet_names(&read_part(&mut zip, "xl/workbook.xml").ok()?);
        let mut out = Original {
            lost: crate::losses::fixed_losses(path),
            ..Original::default()
        };
        let workbook = "xl/workbook.xml";
        if let Some(rels) = parts::text(&mut zip, &rels_path(workbook)) {
            let rels = parts::read_rels(workbook, &rels).unwrap_or_default();
            for r in rels.into_iter().filter(|r| r.kind.ends_with(PERSONS)) {
                if out.parts.take(&mut zip, &r.target) {
                    out.persons.push(r);
                }
            }
        }
        for (name, part) in names.into_iter().zip(parts) {
            let Some((_, id)) = sheets.iter().find(|(n, _)| *n == name) else {
                continue;
            };
            let rels = part.as_ref().and_then(|part| {
                let rels = parts::text(&mut zip, &rels_path(part))?;
                parts::read_rels(part, &rels)
            });
            let text = part.and_then(|part| {
                let mut s = String::new();
                let entry = zip.by_name(&part).ok()?;
                entry.take(MAX_PART).read_to_string(&mut s).ok()?;
                Some(s)
            });
            let mut sheet = text.as_ref().map(|t| read_sheet(t)).unwrap_or_default();
            let boxes = text.and_then(|t| legacy_drawing(&t));
            for r in rels.unwrap_or_default() {
                let wanted = r.kind.ends_with(COMMENTS)
                    || r.kind.ends_with(THREADS)
                    || (r.kind.ends_with(VML) && Some(&r.id) == boxes.as_ref());
                if !wanted {
                } else if out.parts.take(&mut zip, &r.target) {
                    sheet.comments.push(r);
                } else {
                    sheet.comments_lost = true;
                }
            }
            sheet.name = name;
            sheet.id = *id;
            out.sheets.push(sheet);
        }
        Some(out)
    }

    /// `now` tells for a sheet id its position, name and moved lines, if it still exists.
    pub fn place(&self, now: impl Fn(u32) -> Option<(usize, String, Vec<Move>)>) -> Placed {
        let mut at = Vec::new();
        let mut sheets = Vec::new();
        for s in &self.sheets {
            let (pos, now) = match now(s.id) {
                Some((pos, name, moves)) => (Some(pos), Some(SheetNow::new(name, moves))),
                None => (None, None),
            };
            at.push(pos);
            sheets.push((s.name.clone(), now));
        }
        Placed {
            at,
            sheets: Sheets { sheets },
        }
    }

    pub fn losses(&self, placed: &Placed) -> Vec<Loss> {
        let mut lost = self.lost.clone();
        for i in 0..self.sheets.len() {
            lost.extend(self.additions(i, placed).lost);
        }
        lost.sort();
        lost.dedup();
        lost
    }

    /// Adds what can be kept to the file the engine wrote to `path`.
    pub fn write(&self, placed: &Placed, path: &Path) -> Result<(), String> {
        let (mut zip, parts) =
            crate::frozen::sheet_parts(path).ok_or("cannot read the saved file")?;
        let mut changed = BTreeMap::new();
        let mut new_parts = BTreeMap::new();
        let mut persons = false;
        for (i, at) in placed.at.iter().enumerate() {
            let mut add = self.additions(i, placed);
            if add.is_empty() {
                continue;
            }
            let Some(Some(part)) = at.and_then(|at| parts.get(at)) else {
                continue;
            };
            let sheet = read_part(&mut zip, part)?;
            let sheet = with_elements(&sheet, &add).ok_or("cannot read the saved sheet")?;
            changed.insert(part.clone(), sheet.into_bytes());
            if !add.rels.is_empty() {
                let path = rels_path(part);
                let old = zip.index_for_name(&path).is_some();
                let old = old.then(|| read_part(&mut zip, &path)).transpose()?;
                let rels = parts::with_rels(part, old.as_deref(), &add.rels)
                    .ok_or("cannot read the saved relationships")?;
                changed.insert(path, rels.into_bytes());
            }
            new_parts.append(&mut add.parts);
            if add.rels.iter().any(|r| r.kind.ends_with(THREADS)) {
                persons = true;
            }
        }
        if persons {
            let book = "xl/workbook.xml";
            let path = rels_path(book);
            let mut people = Additions::default();
            for r in &self.persons {
                people.part(r, &self.parts, None);
            }
            let rels = parts::with_rels(book, Some(&read_part(&mut zip, &path)?), &people.rels)
                .ok_or("cannot read the saved relationships")?;
            changed.insert(path, rels.into_bytes());
            new_parts.append(&mut people.parts);
        }
        if !new_parts.is_empty() {
            let types = "[Content_Types].xml";
            let list = read_part(&mut zip, types)?;
            let list = self
                .parts
                .add(new_parts, &list, &mut changed)
                .ok_or("cannot read the saved list of parts")?;
            changed.insert(types.to_owned(), list.into_bytes());
        }
        drop(zip);
        if changed.is_empty() {
            return Ok(());
        }
        rewrite(path, changed)
    }

    /// What sheet `i` of the original adds where it is now; nothing if it was deleted.
    fn additions(&self, i: usize, placed: &Placed) -> Additions {
        let mut add = Additions::default();
        let sheet = &self.sheets[i];
        let (_, Some(now)) = &placed.sheets.sheets[i] else {
            return add;
        };
        if sheet.unreadable {
            add.lost.push(Loss::Validation);
        }
        let home = Home {
            sheet: i,
            now,
            sheets: &placed.sheets,
        };
        for e in &sheet.elements {
            let mut e = e.clone();
            let keep = match e.local() {
                "dataValidations" => home.rules(&mut e, &mut add.lost),
                "rowBreaks" => breaks(&mut e, &now.changes, Lines::Rows),
                "colBreaks" => breaks(&mut e, &now.changes, Lines::Cols),
                _ => true,
            };
            if keep {
                add.elements.push(e);
            }
        }
        for e in &sheet.extensions {
            let mut e = e.clone();
            if home.rules(&mut e, &mut add.lost) {
                add.extensions.push(e);
            }
        }
        if sheet.comments_lost || self.comments(sheet, now, &mut add).is_none() {
            add.lost.push(Loss::Comments);
        }
        add
    }

    /// Adds the comments of `sheet`. `None` when they cannot be moved with their cells.
    fn comments(&self, sheet: &OriginalSheet, now: &SheetNow, add: &mut Additions) -> Option<()> {
        let mut texts = Vec::new();
        let mut boxes = None;
        for rel in &sheet.comments {
            let text = self.parts.text(&rel.target)?;
            if rel.kind.ends_with(VML) {
                boxes = Some((rel, text));
                continue;
            }
            let (new, any) = comments::texts(text, &now.moves)?;
            if any {
                texts.push((rel, new));
            }
        }
        // Without notes the drawing holds only what is not kept (buttons, objects).
        if texts.is_empty() {
            return Some(());
        }
        let boxes = match boxes {
            Some((rel, text)) => match comments::shapes(text, &now.moves) {
                Some(new) => Some((rel, Some(new))),
                // Some programs write HTML into these drawings, which is no XML. As long
                // as nothing moved, one that only holds notes can stay as it is.
                None if now.moves.is_empty()
                    && text.matches("ObjectType=").count()
                        == text.matches("ObjectType=\"Note\"").count() =>
                {
                    Some((rel, None))
                }
                None => return None,
            },
            None => None,
        };
        for (rel, new) in texts {
            add.part(rel, &self.parts, Some(new));
        }
        if let Some((rel, new)) = boxes {
            let id = add.part(rel, &self.parts, new);
            add.elements.push(refers("legacyDrawing", id));
        }
        Some(())
    }
}

/// The package at `path` without its notes, if it has any. The editing engine has no use
/// for them and cannot open files that name their part by its full path, as openpyxl does.
pub(crate) fn without_comments(path: &Path) -> Option<Vec<u8>> {
    let (mut zip, sheets) = crate::frozen::sheet_parts(path)?;
    let mut changed = BTreeMap::new();
    for part in sheets.iter().flatten() {
        let path = rels_path(part);
        let new = parts::text(&mut zip, &path).and_then(|t| parts::without_comments(&t));
        if let Some(new) = new {
            changed.insert(path, new.into_bytes());
        }
    }
    if changed.is_empty() {
        return None;
    }
    let out = crate::package::copy(&mut zip, std::io::Cursor::new(Vec::new()), changed);
    Some(out.ok()?.into_inner())
}

/// The names in `workbook.xml`, in order.
fn sheet_names(workbook: &str) -> Vec<String> {
    static SHEET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<(?:\w+:)?sheet\b[^>]*>").expect("valid regex"));
    SHEET
        .find_iter(workbook)
        .map(|m| {
            let name = crate::frozen::attr(m.as_str(), "name").unwrap_or_default();
            quick_xml::escape::unescape(&name).map_or_else(|_| name.clone(), |n| n.into_owned())
        })
        .collect()
}

/// The element around everything in a sheet part, without its content.
fn root(xml: &str) -> Option<Node> {
    static ROOT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<(?:\w+:)?worksheet\b[^>]*>").expect("valid regex"));
    let tag = ROOT.find(xml)?.as_str().trim_end_matches(['>', '/']);
    xml::element(&format!("{tag}/>"))
}

/// Where the cells of a sheet part end.
fn cells_end(xml: &str) -> Option<usize> {
    static END: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"</(?:\w+:)?sheetData\s*>|<(?:\w+:)?sheetData\s*/>").expect("valid regex")
    });
    END.find(xml).map(|m| m.end())
}

/// The relationship of the drawing with the boxes of the notes in a sheet part.
fn legacy_drawing(xml: &str) -> Option<String> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<(?:\w+:)?legacyDrawing\s[^>]*?\w+:id\s*=\s*["']([^"']*)["']"#)
            .expect("valid regex")
    });
    let after = &xml[cells_end(xml)?..];
    TAG.captures(after).map(|c| c[1].to_owned())
}

/// Takes what is to be kept out of the sheet part `xml`.
fn read_sheet(xml: &str) -> OriginalSheet {
    let mut out = OriginalSheet::default();
    let has_rules = || xml.contains("dataValidation ") || xml.contains("dataValidation>");
    let parsed = (|| {
        let root = root(xml)?;
        let ns = match root.name.split_once(':') {
            Some((p, _)) => root.attr(&format!("xmlns:{p}")),
            None => root.attr("xmlns"),
        };
        // The "strict" variant names its elements differently from what the engine writes.
        if ns.as_deref() != Some(MAIN_NS) {
            return None;
        }
        Some((root, xml::elements(&xml[cells_end(xml)?..])?))
    })();
    let Some((root, elements)) = parsed else {
        out.unreadable = has_rules();
        return out;
    };
    let ignorable: Vec<String> = root
        .attr("mc:Ignorable")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let take = |text: &str| {
        let mut n = xml::element(text)?;
        n.strip(&ignorable);
        n.declare(&root);
        Some(n)
    };
    if let Some(pr) = sheet_properties(xml).and_then(take) {
        out.elements.extend(kept_properties(pr));
    }
    for (name, text) in elements {
        match name {
            "dataValidations" => match take(text) {
                Some(n) => out.elements.push(n),
                None => out.unreadable = true,
            },
            "printOptions" | "pageMargins" | "headerFooter" | "rowBreaks" | "colBreaks" => {
                out.elements.extend(take(text));
            }
            "pageSetup" => {
                // `r:id` names a printer driver's settings, which are not kept
                out.elements.extend(take(text).map(|mut n| {
                    n.attrs.retain(|(a, _)| xml::local(a) != "id");
                    n
                }));
            }
            "extLst" => {
                let Some(list) = xml::element(text) else {
                    out.unreadable |= text.contains("dataValidation");
                    continue;
                };
                for ext in list.nodes() {
                    let uri = ext.attr("uri").unwrap_or_default().to_ascii_uppercase();
                    if EXTENSIONS.contains(&uri.as_str()) {
                        let mut ext = ext.clone();
                        ext.strip(&ignorable);
                        ext.declare(&list);
                        ext.declare(&root);
                        out.extensions.push(ext);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The `sheetPr` element, which stands before the cells.
fn sheet_properties(xml: &str) -> Option<&str> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"<(?:\w+:)?(sheetPr|dimension|sheetViews|sheetFormatPr|cols|sheetData)\b")
            .expect("valid regex")
    });
    let found = HEAD.captures(xml).filter(|c| &c[1] == "sheetPr")?;
    let from = &xml[found.get(0)?.start()..];
    let open = from.find('>')? + 1;
    if from[..open].ends_with("/>") {
        return Some(&from[..open]);
    }
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"</(?:\w+:)?sheetPr\s*>").expect("valid regex"));
    Some(&from[..END.find(from)?.end()])
}

/// Tab colour, outline and "fit to page" of a `sheetPr`; the rest belongs to things that
/// are not saved (macros, filter state).
fn kept_properties(mut pr: Node) -> Option<Node> {
    pr.attrs.retain(|(n, _)| n.starts_with("xmlns"));
    pr.retain(|n| matches!(n.local(), "tabColor" | "outlinePr" | "pageSetUpPr"));
    let any = pr.nodes().next().is_some();
    any.then_some(pr)
}

/// Moves page breaks with their lines; `false` when none is left.
fn breaks(list: &mut Node, changes: &[LineChange], lines: Lines) -> bool {
    list.retain(|b| {
        // a break before a deleted line goes with it
        let Some(n) = b.attr("id").and_then(|v| v.trim().parse().ok()) else {
            return false;
        };
        let Some(n) = shift::line(changes, lines, n) else {
            return false;
        };
        b.set_attr("id", &n.to_string());
        true
    });
    let count = list.nodes().count().to_string();
    let manual = list
        .nodes()
        .filter(|b| b.attr("man").is_some_and(|m| m == "1" || m == "true"));
    let manual = manual.count().to_string();
    list.set_attr("count", &count);
    list.set_attr("manualBreakCount", &manual);
    count != "0"
}

/// A sheet of the original file, as its rules see the workbook.
struct Home<'a> {
    sheet: usize,
    now: &'a SheetNow,
    sheets: &'a Sheets,
}

impl Home<'_> {
    /// Moves the input rules and sparklines in `node` with their cells; those whose cells
    /// were deleted go. `false` when nothing is left.
    fn rules(&self, node: &mut Node, lost: &mut Vec<Loss>) -> bool {
        let mut any = false;
        node.retain(|n| {
            let keep = match n.local() {
                "dataValidation" => match self.rule(n) {
                    Some(keep) => keep,
                    None => {
                        lost.push(Loss::Validation);
                        false
                    }
                },
                // a sparkline without its data is of no use
                "sparkline" => self.rule(n) == Some(true) && !points_nowhere(n),
                // the dates below a group of sparklines
                "f" => {
                    self.formula(n, (0, 0));
                    return true;
                }
                "sparklineGroups" | "sparklineGroup" | "sparklines" | "dataValidations" => {
                    self.rules(n, lost)
                }
                _ => return true,
            };
            any |= keep;
            keep
        });
        if node.local() == "dataValidations" {
            let count = node
                .nodes()
                .filter(|n| n.local() == "dataValidation")
                .count();
            node.set_attr("count", &count.to_string());
        }
        any
    }

    /// Moves one rule. `Some(false)` when its cells are gone, `None` when it cannot be
    /// kept.
    fn rule(&self, rule: &mut Node) -> Option<bool> {
        let of = |n: &Node| n.local() == "sqref";
        let cells = match rule.nodes().find(|n| of(n)) {
            Some(n) => n.text(),
            None => rule.attr("sqref")?,
        };
        let moved = shift::sqref(&cells, &self.now.changes)?;
        if moved.text.is_empty() {
            return Some(false);
        }
        if moved.text != cells {
            if rule.nodes().any(of) {
                rule.nodes_mut()
                    .filter(|n| of(n))
                    .for_each(|n| n.set_text(&moved.text));
            } else {
                rule.set_attr("sqref", &moved.text);
            }
        }
        self.formulas(rule, moved.rebase)?;
        Some(true)
    }

    /// Moves the references in the formulas inside `node`.
    fn formulas(&self, node: &mut Node, rebase: (i64, i64)) -> Option<()> {
        for n in node.nodes_mut() {
            // `formula1` holds the text itself or, in extensions, an `f` with it
            let leaf =
                matches!(n.local(), "formula1" | "formula2" | "f") && n.nodes().next().is_none();
            if leaf {
                self.formula(n, rebase)?;
            } else {
                self.formulas(n, rebase)?;
            }
        }
        Some(())
    }

    /// Moves the references in the formula that is the text of `node`.
    fn formula(&self, node: &mut Node, rebase: (i64, i64)) -> Option<()> {
        let old = node.text();
        let new = shift::formula(&old, self.sheet, self.sheets, rebase)?;
        if new != old {
            node.set_text(&new);
        }
        Some(())
    }
}

/// Whether a formula right inside `node` lost its cells.
fn points_nowhere(node: &Node) -> bool {
    node.nodes()
        .any(|n| n.local() == "f" && n.text().contains("#REF!"))
}

/// The sheet part `xml` with the additions at the places the schema has for them.
fn with_elements(xml: &str, add: &Additions) -> Option<String> {
    let place = |name: &str| ORDER.iter().position(|n| *n == name);
    let text = |n: &Node| {
        let mut s = String::new();
        n.write(&mut s);
        s
    };
    let end = cells_end(xml)?;
    let close = xml.rfind("</worksheet>").filter(|&c| c >= end)?;
    let mut tail: Vec<(usize, String)> = Vec::new();
    let mut last = place("sheetData")?;
    for (name, t) in xml::elements(&xml[end..close])? {
        last = place(name).unwrap_or(last);
        tail.push((last, t.to_owned()));
    }
    let mut head = String::new();
    for e in &add.elements {
        match place(e.local())? {
            0 => head = text(e),
            n => tail.push((n, text(e))),
        }
    }
    if !add.extensions.is_empty() {
        let new: String = add.extensions.iter().map(text).collect();
        let list = place("extLst")?;
        match tail.iter_mut().find(|(n, _)| *n == list) {
            Some((_, t)) => t.insert_str(t.rfind("</extLst>")?, &new),
            None => tail.push((list, format!("<extLst>{new}</extLst>"))),
        }
    }
    tail.sort_by_key(|(n, _)| *n);

    let mut out = String::with_capacity(xml.len() + 1024);
    let start = xml.find("<worksheet")?;
    let start = start + xml[start..].find('>')? + 1;
    out.push_str(&xml[..start]);
    if sheet_properties(xml).is_none() {
        out.push_str(&head);
    }
    out.push_str(&xml[start..end]);
    out.extend(tail.into_iter().map(|(_, t)| t));
    out.push_str(&xml[close..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = r#"<?xml version="1.0"?><x:worksheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:mc="m" xmlns:xr="r" mc:Ignorable="xr"><x:sheetPr codeName="S"><x:tabColor rgb="FF00FF00"/></x:sheetPr><x:sheetData><x:row r="1"/></x:sheetData><x:dataValidations count="2"><x:dataValidation type="list" sqref="A2:A5 C1" xr:uid="{1}"><x:formula1>'A b'!$A$1:$A$9</x:formula1></x:dataValidation><x:dataValidation type="custom" sqref="B2"><x:formula1>[1]S!A1</x:formula1></x:dataValidation></x:dataValidations><x:pageSetup r:id="rId1" xmlns:r="rel" orientation="landscape"/><x:rowBreaks count="1"><x:brk id="4" man="1"/></x:rowBreaks><x:extLst><x:ext uri="{ccE6A557-97BC-4b89-ADB6-D9C93CAAB3DF}" xmlns:x14="x"><x14:dataValidations xmlns:xm="xm" count="1"><x14:dataValidation type="list"><x14:formula1><xm:f>Other!$A$1</xm:f></x14:formula1><xm:sqref>D4</xm:sqref></x14:dataValidation></x14:dataValidations></x:ext></x:extLst></x:worksheet>"#;

    const SAVED: &str = r#"<?xml version="1.0"?><worksheet xmlns="main"><dimension ref="A1"/><sheetData/><mergeCells/><hyperlinks/><extLst><ext uri="cf"/></extLst></worksheet>"#;

    fn original(xml: &str) -> Original {
        let mut sheet = read_sheet(xml);
        sheet.name = "S".into();
        Original {
            sheets: vec![sheet],
            ..Original::default()
        }
    }

    /// The sheet with one row inserted on top.
    fn moved(o: &Original) -> Placed {
        o.place(|id| {
            let change = LineChange {
                sheet_id: id,
                lines: Lines::Rows,
                insert: true,
                at: 0,
                count: 1,
            };
            Some((0, "S".into(), vec![Move::Lines(change)]))
        })
    }

    #[test]
    fn prefixed_parts_are_kept_and_put_in_order() {
        let o = original(SHEET);
        let placed = moved(&o);
        // the rule that points into another file
        assert_eq!(o.losses(&placed), [Loss::Validation]);
        let out = with_elements(SAVED, &o.additions(0, &placed)).unwrap();
        let ns = r#"xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main""#;
        assert_eq!(
            out,
            format!(
                r#"<?xml version="1.0"?><worksheet xmlns="main"><x:sheetPr {ns}><x:tabColor rgb="FF00FF00"/></x:sheetPr><dimension ref="A1"/><sheetData/><mergeCells/><x:dataValidations count="1" {ns}><x:dataValidation type="list" sqref="A3:A6 C2"><x:formula1>'A b'!$A$1:$A$9</x:formula1></x:dataValidation></x:dataValidations><hyperlinks/><x:pageSetup xmlns:r="rel" orientation="landscape" {ns}/><x:rowBreaks count="1" {ns} manualBreakCount="1"><x:brk id="5" man="1"/></x:rowBreaks><extLst><ext uri="cf"/><x:ext uri="{{ccE6A557-97BC-4b89-ADB6-D9C93CAAB3DF}}" xmlns:x14="x" {ns}><x14:dataValidations xmlns:xm="xm" count="1"><x14:dataValidation type="list"><x14:formula1><xm:f>Other!$A$1</xm:f></x14:formula1><xm:sqref>D5</xm:sqref></x14:dataValidation></x14:dataValidations></x:ext></extLst></worksheet>"#
            )
        );
    }

    #[test]
    fn rules_that_cannot_be_read_are_reported() {
        let strict = SHEET.replace(
            "schemas.openxmlformats.org/spreadsheetml/2006",
            "purl.oclc.org/ooxml/spreadsheetml",
        );
        let cut = &SHEET[..SHEET.len() - 40];
        for xml in [strict.as_str(), cut] {
            let o = original(xml);
            assert_eq!(o.losses(&moved(&o)), [Loss::Validation]);
            assert!(o.additions(0, &moved(&o)).elements.is_empty());
        }
    }

    #[test]
    fn damaged_parts_never_panic() {
        let mut seed = 0x5EED_u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for _ in 0..3000 {
            let mut chars: Vec<char> = SHEET.chars().collect();
            for _ in 0..1 + next() % 6 {
                let i = next() % chars.len().max(1);
                if i == 0 {
                    break;
                }
                match next() % 3 {
                    0 => chars[i] = ['<', '>', '"', '/', 'ä', '\'', '$', '9', ':'][next() % 9],
                    1 => drop(chars.remove(i)),
                    _ => chars.truncate(i),
                }
            }
            let o = original(&chars.into_iter().collect::<String>());
            let placed = moved(&o);
            o.losses(&placed);
            with_elements(SAVED, &o.additions(0, &placed));
        }
    }
}
