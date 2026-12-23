//! A small XML tree for the parts carried over: what is not touched is written back
//! exactly as it was read.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

/// Deeper nesting than any spreadsheet program writes; protects the stack.
const MAX_DEPTH: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Node {
    /// With its prefix, as written.
    pub name: String,
    /// Values as written, that is, still escaped.
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Child>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Child {
    Node(Node),
    /// Text, comments and so on, as written.
    Raw(String),
}

/// `name` without its namespace prefix.
pub(super) fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn prefix(name: &str) -> &str {
    name.split_once(':').map_or("", |(p, _)| p)
}

fn start(e: &BytesStart) -> Option<Node> {
    let mut node = Node {
        name: e.name().as_ref().to_owned(),
        attrs: Vec::new(),
        children: Vec::new(),
    };
    for a in e.attributes().with_checks(false) {
        let a = a.ok()?;
        // Quotes are always written as `"`, so one inside must be escaped.
        let value = a.value.replace('"', "&quot;");
        node.attrs.push((a.key.as_ref().to_owned(), value));
    }
    Some(node)
}

/// Parses `xml`, a document or a run of elements. `None` when it is not well-formed.
pub(super) fn parse(xml: &str) -> Option<Vec<Child>> {
    let mut reader = Reader::from_str(xml);
    let mut open: Vec<Node> = Vec::new();
    let mut top = Vec::new();
    let mut from = 0;
    loop {
        let event = reader.read_event().ok()?;
        let to = usize::try_from(reader.buffer_position()).ok()?;
        let child = match event {
            Event::Start(e) => {
                if open.len() >= MAX_DEPTH {
                    return None;
                }
                open.push(start(&e)?);
                None
            }
            Event::Empty(e) => Some(Child::Node(start(&e)?)),
            Event::End(_) => Some(Child::Node(open.pop()?)),
            Event::Eof => break,
            _ => Some(Child::Raw(xml.get(from..to)?.to_owned())),
        };
        if let Some(c) = child {
            match open.last_mut() {
                Some(parent) => parent.children.push(c),
                None => top.push(c),
            }
        }
        from = to;
    }
    open.is_empty().then_some(top)
}

/// The single element in `xml`.
pub(super) fn element(xml: &str) -> Option<Node> {
    parse(xml)?.into_iter().find_map(|c| match c {
        Child::Node(n) => Some(n),
        Child::Raw(_) => None,
    })
}

/// The elements of `xml` up to the end tag that closes the element around them: local
/// name and text of each. Does not build trees, so it is cheap for long parts.
pub(super) fn elements(xml: &str) -> Option<Vec<(&str, &str)>> {
    let mut reader = Reader::from_str(xml);
    // the end tag of the surrounding element has no start here
    reader.config_mut().allow_unmatched_ends = true;
    let mut out = Vec::new();
    let mut depth = 0;
    let mut from = 0;
    let mut begin = 0;
    loop {
        let event = reader.read_event().ok()?;
        let to = usize::try_from(reader.buffer_position()).ok()?;
        let done = match event {
            Event::Start(_) => {
                if depth == 0 {
                    begin = from;
                }
                depth += 1;
                false
            }
            Event::Empty(_) => {
                if depth == 0 {
                    begin = from;
                }
                depth == 0
            }
            Event::End(_) if depth == 0 => return Some(out),
            Event::End(_) => {
                depth -= 1;
                depth == 0
            }
            Event::Eof => return (depth == 0).then_some(out),
            _ => false,
        };
        if done {
            let text = xml.get(begin..to)?;
            let name = text[1..]
                .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
                .next()?;
            out.push((local(name), text));
        }
        from = to;
    }
}

/// `root` as a whole part.
pub(super) fn document(root: &Node) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    root.write(&mut out);
    out
}

impl Node {
    pub fn local(&self) -> &str {
        local(&self.name)
    }

    /// The value of the attribute `name` (with prefix), unescaped.
    pub fn attr(&self, name: &str) -> Option<String> {
        let (_, v) = self.attrs.iter().find(|(n, _)| n == name)?;
        Some(unescape(v))
    }

    pub fn set_attr(&mut self, name: &str, value: &str) {
        let value = quick_xml::escape::escape(value).into_owned();
        match self.attrs.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => *v = value,
            None => self.attrs.push((name.to_owned(), value)),
        }
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.children.iter().filter_map(|c| match c {
            Child::Node(n) => Some(n),
            Child::Raw(_) => None,
        })
    }

    pub fn nodes_mut(&mut self) -> impl Iterator<Item = &mut Node> {
        self.children.iter_mut().filter_map(|c| match c {
            Child::Node(n) => Some(n),
            Child::Raw(_) => None,
        })
    }

    /// Keeps the child elements `keep` says yes to (it may change them).
    pub fn retain(&mut self, mut keep: impl FnMut(&mut Node) -> bool) {
        self.children.retain_mut(|c| match c {
            Child::Node(n) => keep(n),
            Child::Raw(_) => true,
        });
    }

    /// The text directly inside, unescaped.
    pub fn text(&self) -> String {
        let raw: String = self
            .children
            .iter()
            .filter_map(|c| match c {
                Child::Raw(t) => Some(t.as_str()),
                Child::Node(_) => None,
            })
            .collect();
        unescape(&raw)
    }

    pub fn set_text(&mut self, text: &str) {
        self.children = vec![Child::Raw(
            quick_xml::escape::partial_escape(text).into_owned(),
        )];
    }

    pub fn write(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (n, v) in &self.attrs {
            out.push(' ');
            out.push_str(n);
            out.push_str("=\"");
            out.push_str(v);
            out.push('"');
        }
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for c in &self.children {
            match c {
                Child::Node(n) => n.write(out),
                Child::Raw(t) => out.push_str(t),
            }
        }
        out.push_str("</");
        out.push_str(&self.name);
        out.push('>');
    }

    /// Removes attributes and elements with one of these prefixes: extras a reader may
    /// ignore, but only where the root element says so (`mc:Ignorable`).
    pub fn strip(&mut self, prefixes: &[String]) {
        let extra = |name: &str| {
            let p = prefix(name);
            !p.is_empty() && prefixes.iter().any(|x| x == p)
        };
        self.attrs.retain(|(n, _)| !extra(n));
        self.retain(|c| {
            if extra(&c.name) {
                return false;
            }
            c.strip(prefixes);
            true
        });
    }

    /// Declares the namespace prefixes used in here that only `root` declared, so the
    /// element can stand in another document.
    pub fn declare(&mut self, root: &Node) {
        let mut used = Vec::new();
        self.undeclared(&mut Vec::new(), &mut used);
        for p in used {
            let name = format!("xmlns:{p}");
            if let Some((n, v)) = root.attrs.iter().find(|(n, _)| *n == name) {
                self.attrs.push((n.clone(), v.clone()));
            }
        }
    }

    fn undeclared(&self, known: &mut Vec<String>, used: &mut Vec<String>) {
        let before = known.len();
        known.extend(
            self.attrs
                .iter()
                .filter_map(|(n, _)| n.strip_prefix("xmlns:").map(str::to_owned)),
        );
        let names = std::iter::once(&self.name).chain(self.attrs.iter().map(|(n, _)| n));
        for name in names {
            let p = prefix(name);
            if !matches!(p, "" | "xmlns" | "xml")
                && !known.iter().chain(used.iter()).any(|k| k == p)
            {
                used.push(p.to_owned());
            }
        }
        for n in self.nodes() {
            n.undeclared(known, used);
        }
        known.truncate(before);
    }
}

fn unescape(s: &str) -> String {
    quick_xml::escape::unescape(s).map_or_else(|_| s.to_owned(), |v| v.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_xml_is_written_back_as_read() {
        let xml = r#"<a x="1 &amp; 2"><!-- c --><p:b>t &lt; &#x41;</p:b> <c/></a>"#;
        let n = element(xml).unwrap();
        let mut out = String::new();
        n.write(&mut out);
        assert_eq!(out, xml);
        assert_eq!(n.attr("x").as_deref(), Some("1 & 2"));
        assert_eq!(n.nodes().next().unwrap().text(), "t < A");
    }

    #[test]
    fn broken_and_very_deep_xml_is_refused() {
        assert_eq!(parse("<a><b></a>"), None);
        assert_eq!(parse("<a>"), None);
        assert_eq!(parse(&"<a>".repeat(100_000)), None);
    }

    #[test]
    fn elements_stop_at_the_end_of_the_parent() {
        let xml = r#"<x:m n="1"><c/></x:m> <d/></worksheet>"#;
        assert_eq!(
            elements(xml).unwrap(),
            [("m", r#"<x:m n="1"><c/></x:m>"#), ("d", "<d/>")]
        );
        assert!(elements("<a><b/>").is_none());
    }

    #[test]
    fn prefixes_are_declared_or_stripped() {
        let root = element(r#"<r xmlns:xm="u:xm" xmlns:xr="u:xr" xmlns:q="u:q"/>"#).unwrap();
        let mut n = element(r#"<a xr:uid="1"><xm:f>1</xm:f><q:z xmlns:q="u:own"/></a>"#).unwrap();
        n.strip(&["xr".into()]);
        n.declare(&root);
        let mut out = String::new();
        n.write(&mut out);
        assert_eq!(
            out,
            r#"<a xmlns:xm="u:xm"><xm:f>1</xm:f><q:z xmlns:q="u:own"/></a>"#
        );
    }
}
