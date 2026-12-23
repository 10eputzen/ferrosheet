//! Parts of a package (comments, drawings and so on) with everything they refer to.

use std::collections::BTreeMap;
use std::io::{Read, Seek};

use super::xml::{self, Node};

/// Bigger parts are not carried over.
const MAX_PART: u64 = 512 << 20;

const PACKAGE_RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// A relationship to another part of the package.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Rel {
    pub id: String,
    /// The type, a URI.
    pub kind: String,
    /// Path of the part in the package.
    pub target: String,
}

pub(super) struct Part {
    pub content: Vec<u8>,
    content_type: String,
    /// Its relationships as written, if it has any.
    rels: Option<Vec<u8>>,
    /// The parts these point to.
    needs: Vec<Rel>,
}

/// Parts of the original file by path.
#[derive(Default)]
pub(super) struct Parts {
    parts: BTreeMap<String, Part>,
    types: Option<Node>,
}

/// Parts the editing engine writes itself; nothing carried over may refer to them.
fn written_by_engine(path: &str) -> bool {
    path.starts_with("xl/worksheets/")
        || path.starts_with("xl/_rels/")
        || !path.starts_with("xl/")
        || matches!(
            path,
            "xl/workbook.xml"
                | "xl/styles.xml"
                | "xl/sharedStrings.xml"
                | "xl/metadata.xml"
                | "xl/theme/theme1.xml"
        )
}

/// Where the relationships of the part `path` are.
pub(super) fn rels_path(path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let slash = if dir.is_empty() { "" } else { "/" };
    format!("{dir}{slash}_rels/{name}.rels")
}

/// The path `target` means in the relationships of the part `from`.
fn resolve(from: &str, target: &str) -> String {
    if let Some(abs) = target.strip_prefix('/') {
        return abs.to_owned();
    }
    let mut dirs: Vec<&str> = from.split('/').collect();
    dirs.pop();
    for step in target.split('/') {
        match step {
            "" | "." => {}
            ".." => drop(dirs.pop()),
            s => dirs.push(s),
        }
    }
    dirs.join("/")
}

/// How the relationships of the part `from` name the part `path`. Programs that build the
/// path themselves, the editing engine among them, expect it relative.
fn relative(from: &str, path: &str) -> String {
    let mut from: Vec<&str> = from.split('/').collect();
    from.pop();
    let to: Vec<&str> = path.split('/').collect();
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let same = same.min(to.len() - 1);
    let mut steps = vec![".."; from.len() - same];
    steps.extend(&to[same..]);
    steps.join("/")
}

/// The relationships in `text` that stay inside the package; it belongs to `from`.
pub(super) fn read_rels(from: &str, text: &str) -> Option<Vec<Rel>> {
    let list = xml::element(text)?;
    Some(
        list.nodes()
            .filter(|n| n.attr("TargetMode").as_deref() != Some("External"))
            // a link to a cell of the workbook itself
            .filter(|n| !n.attr("Target").is_some_and(|t| t.starts_with('#')))
            .filter_map(|n| {
                Some(Rel {
                    id: n.attr("Id")?,
                    kind: n.attr("Type")?,
                    target: resolve(from, &n.attr("Target")?),
                })
            })
            .collect(),
    )
}

fn bytes<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, path: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let entry = zip.by_name(path).ok()?;
    entry.take(MAX_PART + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MAX_PART).then_some(out)
}

pub(super) fn text<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, path: &str) -> Option<String> {
    String::from_utf8(bytes(zip, path)?).ok()
}

impl Parts {
    /// Takes the part `path` and all it refers to from `zip`. `false` when something is
    /// missing or belongs to what the engine writes.
    pub fn take<R: Read + Seek>(&mut self, zip: &mut zip::ZipArchive<R>, path: &str) -> bool {
        let mut todo = vec![path.to_owned()];
        let mut new = BTreeMap::new();
        while let Some(path) = todo.pop() {
            if self.parts.contains_key(&path) || new.contains_key(&path) {
                continue;
            }
            if written_by_engine(&path) {
                return false;
            }
            let (Some(content), Some(content_type)) = (bytes(zip, &path), self.type_of(zip, &path))
            else {
                return false;
            };
            let rels = bytes(zip, &rels_path(&path));
            let needs = match &rels {
                None => Vec::new(),
                Some(r) => {
                    let list = std::str::from_utf8(r)
                        .ok()
                        .and_then(|r| read_rels(&path, r));
                    let Some(list) = list else { return false };
                    list
                }
            };
            todo.extend(needs.iter().map(|r| r.target.clone()));
            let part = Part {
                content,
                content_type,
                rels,
                needs,
            };
            new.insert(path, part);
        }
        self.parts.extend(new);
        true
    }

    fn type_of<R: Read + Seek>(
        &mut self,
        zip: &mut zip::ZipArchive<R>,
        path: &str,
    ) -> Option<String> {
        if self.types.is_none() {
            self.types = xml::element(&text(zip, "[Content_Types].xml")?);
        }
        let types = self.types.as_ref()?;
        let find = |tag: &str, key: &str, value: &str| {
            types
                .nodes()
                .filter(|n| n.local() == tag)
                .find(|n| n.attr(key).is_some_and(|v| v.eq_ignore_ascii_case(value)))
                .and_then(|n| n.attr("ContentType"))
        };
        let extension = path.rsplit_once('.').map_or("", |(_, e)| e);
        find("Override", "PartName", &format!("/{path}"))
            .or_else(|| find("Default", "Extension", extension))
    }

    pub fn get(&self, path: &str) -> Option<&Part> {
        self.parts.get(path)
    }

    /// What the part `path` refers to.
    pub fn needs(&self, path: &str) -> &[Rel] {
        self.get(path).map_or(&[], |p| &p.needs)
    }

    /// Whether the content type of `path` contains `kind`.
    pub fn is(&self, path: &str, kind: &str) -> bool {
        self.get(path)
            .is_some_and(|p| p.content_type.contains(kind))
    }

    /// The part `path` as text.
    pub fn text(&self, path: &str) -> Option<&str> {
        std::str::from_utf8(&self.get(path)?.content).ok()
    }

    /// `path` and every part it needs.
    pub fn with_needs(&self, path: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut todo = vec![path.to_owned()];
        while let Some(path) = todo.pop() {
            if let Some(part) = self.get(&path)
                && !out.contains(&path)
            {
                todo.extend(part.needs.iter().map(|r| r.target.clone()));
                out.push(path);
            }
        }
        out
    }

    /// Puts the parts `paths` into `changed` (with their new text where one is given) and
    /// into the list of content types `types`.
    pub fn add(
        &self,
        paths: BTreeMap<String, Option<Vec<u8>>>,
        types: &str,
        changed: &mut BTreeMap<String, Vec<u8>>,
    ) -> Option<String> {
        let mut new = String::new();
        for (path, text) in paths {
            let part = self.get(&path)?;
            new += &tag(
                "Override",
                &[
                    ("PartName", &format!("/{path}")),
                    ("ContentType", &part.content_type),
                ],
            );
            if let Some(rels) = &part.rels {
                changed.insert(rels_path(&path), rels.clone());
            }
            changed.insert(path, text.unwrap_or_else(|| part.content.clone()));
        }
        before_end(types, "Types", &new)
    }
}

/// An empty element.
fn tag(name: &str, attrs: &[(&str, &str)]) -> String {
    let mut n = Node {
        name: name.to_owned(),
        attrs: Vec::new(),
        children: Vec::new(),
    };
    for (name, value) in attrs {
        n.set_attr(name, value);
    }
    let mut out = String::new();
    n.write(&mut out);
    out
}

/// `xml` with `new` as the last thing in its outermost element, `name`.
pub(super) fn before_end(xml: &str, name: &str, new: &str) -> Option<String> {
    let at = xml.rfind(&format!("</{name}>"))?;
    Some(format!("{}{new}{}", &xml[..at], &xml[at..]))
}

/// The relationships `xml` of the part `from` (`None`: there are none yet) with `new`
/// added.
pub(super) fn with_rels(from: &str, xml: Option<&str>, new: &[Rel]) -> Option<String> {
    let new: String = new
        .iter()
        .map(|r| {
            let target = relative(from, &r.target);
            tag(
                "Relationship",
                &[("Id", &r.id), ("Type", &r.kind), ("Target", &target)],
            )
        })
        .collect();
    let empty = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="{PACKAGE_RELS}"></Relationships>"#
    );
    before_end(xml.unwrap_or(&empty), "Relationships", &new)
}

/// The relationships `xml` of a sheet without its notes; `None` when it has none.
pub(super) fn without_comments(xml: &str) -> Option<String> {
    let mut list = xml::element(xml)?;
    let before = list.nodes().count();
    list.retain(|n| !n.attr("Type").is_some_and(|t| t.ends_with(super::COMMENTS)));
    if list.nodes().count() == before {
        return None;
    }
    let mut out = String::new();
    list.write(&mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_found_from_the_part_they_belong_to() {
        let from = "xl/worksheets/sheet1.xml";
        assert_eq!(resolve(from, "../media/a.png"), "xl/media/a.png");
        assert_eq!(resolve(from, "/xl/media/a.png"), "xl/media/a.png");
        assert_eq!(resolve(from, "./b.xml"), "xl/worksheets/b.xml");
        assert_eq!(resolve(from, "../../../../a"), "a");
        assert_eq!(relative(from, "xl/media/a.png"), "../media/a.png");
        assert_eq!(relative(from, "xl/worksheets/b.xml"), "b.xml");
        assert_eq!(
            relative("xl/workbook.xml", "xl/persons/p.xml"),
            "persons/p.xml"
        );
        assert_eq!(rels_path(from), "xl/worksheets/_rels/sheet1.xml.rels");
        assert_eq!(rels_path("a.xml"), "_rels/a.xml.rels");
    }
}
