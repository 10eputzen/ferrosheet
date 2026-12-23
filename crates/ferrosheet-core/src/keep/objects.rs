//! Charts, pictures, tables and pivot tables of a sheet: what it takes to add them to the
//! saved one.

use std::collections::BTreeMap;

use crate::Loss;

use super::parts::Rel;
use super::shift::{SheetNow, Sheets};
use super::{Additions, Original, Placed, drawings, pivots, refers, tables, xml};

const CACHE: &str = "/pivotCacheDefinition";

/// Whether an area of rows and columns shares cells with a table.
fn overlap(t: &tables::Table, (rows, cols): super::Cells) -> bool {
    let meet = |a: (u32, u32), b: (u32, u32)| a.0 <= b.1 && b.0 <= a.1;
    meet(t.rows, rows) && meet(t.cols, cols)
}

/// What a pivot table and the data behind it become.
struct Pivot<'a> {
    text: Option<String>,
    cache: &'a Rel,
    cache_text: Option<String>,
}

impl Original {
    /// The tables of the sheet `i` where they are now; `None` for one that is lost.
    /// `text` gives the text of a cell, `filter` is the range with the filter buttons of
    /// the sheet: Excel allows no other in a table.
    pub(super) fn tables(
        &self,
        i: usize,
        now: &SheetNow,
        steady: bool,
        text: &dyn Fn(u32, u32) -> Option<String>,
        filter: Option<super::Cells>,
    ) -> Vec<Option<tables::Table>> {
        let place = |rel: &Rel| {
            let part = self.parts.text(&rel.target)?;
            let table = tables::place(part, &now.changes, steady, text)?;
            (!filter.is_some_and(|f| overlap(&table, f))).then_some(table)
        };
        self.sheets[i].tables.iter().map(place).collect()
    }

    /// The names (in lower case) of tables that are not in `kept`.
    pub(super) fn lost_tables(&self, kept: &[Vec<Option<tables::Table>>]) -> Vec<String> {
        let rels = self.sheets.iter().flat_map(|s| &s.tables);
        rels.filter_map(|rel| {
            let table = xml::element(self.parts.text(&rel.target)?)?;
            Some(table.attr("displayName")?.to_lowercase())
        })
        .filter(|name| {
            let mut kept = kept.iter().flatten().flatten();
            !kept.any(|t| t.name.to_lowercase() == *name)
        })
        .collect()
    }

    fn pivot(
        &self,
        rel: &Rel,
        now: &SheetNow,
        sheets: &Sheets,
        lost_tables: &[String],
    ) -> Option<Pivot<'_>> {
        let needs = self.parts.needs(&rel.target);
        let cache = needs.iter().find(|r| r.kind.ends_with(CACHE))?;
        // the workbook must list it
        self.caches.iter().find(|(_, r)| r.target == cache.target)?;
        let lost = |name: &str| lost_tables.contains(&name.to_lowercase());
        Some(Pivot {
            text: pivots::table(self.parts.text(&rel.target)?, &now.changes)?,
            cache,
            cache_text: pivots::cache(self.parts.text(&cache.target)?, sheets, lost)?,
        })
    }

    /// Whether every pivot table stays where charts look for it.
    pub(super) fn pivots_stay(&self, sheets: &Sheets, lost_tables: &[String]) -> bool {
        self.sheets.iter().zip(&sheets.sheets).all(|(s, (_, now))| {
            s.pivots.is_empty()
                || now.as_ref().is_some_and(|now| {
                    let keeps = |rel| self.pivot(rel, now, sheets, lost_tables).is_some();
                    now.name == s.name && s.pivots.iter().all(keeps)
                })
        })
    }

    /// Adds the objects of the sheet `i`.
    pub(super) fn objects(&self, i: usize, now: &SheetNow, placed: &Placed, add: &mut Additions) {
        let sheet = &self.sheets[i];
        for (element, rel) in &sheet.drawings {
            if self.drawing(element, rel, i, now, placed, add).is_none() {
                add.lost.push(Loss::Drawings);
            }
        }
        let mut ids = Vec::new();
        for (rel, table) in sheet.tables.iter().zip(&placed.tables[i]) {
            match table {
                Some(t) => ids.push(add.part(rel, &self.parts, Some(t.text.clone()))),
                None => add.lost.push(Loss::Tables),
            }
        }
        if !ids.is_empty() {
            add.elements.push(tables::list(ids));
        }
        for rel in &sheet.pivots {
            match self.pivot(rel, now, &placed.sheets, &placed.lost_tables) {
                Some(p) => {
                    add.part(rel, &self.parts, p.text);
                    if let Some(text) = p.cache_text {
                        let text = Some(text.into_bytes());
                        add.parts.insert(p.cache.target.clone(), text);
                    }
                }
                None => add.lost.push(Loss::PivotTables),
            }
        }
    }

    fn drawing(
        &self,
        element: &str,
        rel: &Rel,
        i: usize,
        now: &SheetNow,
        placed: &Placed,
        add: &mut Additions,
    ) -> Option<()> {
        let mut text = None;
        let mut charts = BTreeMap::new();
        if element == "drawing" {
            let sheets = &placed.sheets;
            let part = self.parts.text(&rel.target)?;
            let drawing = drawings::drawing(part, &now.changes, i, sheets)?;
            for path in self.parts.with_needs(&rel.target) {
                if ["drawingml.chart+xml", "chartex+xml"]
                    .iter()
                    .any(|kind| self.parts.is(&path, kind))
                {
                    let part = self.parts.text(&path)?;
                    let chart = drawings::chart(part, i, sheets, placed.pivots_stay)?;
                    if let Some(text) = chart {
                        charts.insert(path, Some(text.into_bytes()));
                    }
                }
            }
            if drawing.lost {
                add.lost.push(Loss::Drawings);
            }
            text = drawing.text;
        }
        let id = add.part(rel, &self.parts, text);
        add.parts.append(&mut charts);
        add.elements.push(refers(element, id));
        Some(())
    }
}
