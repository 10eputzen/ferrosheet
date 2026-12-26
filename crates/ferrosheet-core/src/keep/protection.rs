//! Which cells stay unlocked or hide their formula in a protected sheet. The editing engine
//! drops both, and a sheet protected again would then lock its input cells too. So they are
//! noted in the font family of the cells while the file is edited: that number is not shown
//! anywhere, and the engine carries it along when cells move, are copied or restyled.

use super::xml::{Child, Node, document, element};

/// Added to the font family per [`kind`]; real families go up to 14.
const STEP: u32 = 1000;

/// 0 for a cell as usual (locked, formula shown), +1 unlocked, +2 formula hidden.
fn kind(xf: &Node) -> u32 {
    let Some(p) = xf.nodes().find(|n| n.local() == "protection") else {
        return 0;
    };
    let is = |name: &str, values: [&str; 2]| {
        let value = p.attr(name).unwrap_or_default();
        values.contains(&value.trim())
    };
    u32::from(is("locked", ["0", "false"])) + 2 * u32::from(is("hidden", ["1", "true"]))
}

fn child<'a>(node: &'a mut Node, name: &str) -> Option<&'a mut Node> {
    node.nodes_mut().find(|n| n.local() == name)
}

fn number(node: &Node, name: &str) -> Option<u32> {
    node.attr(name)?.trim().parse().ok()
}

fn family(font: &Node) -> u32 {
    let family = font.nodes().find(|n| n.local() == "family");
    family.and_then(|f| number(f, "val")).unwrap_or(2)
}

fn set_family(font: &mut Node, value: u32) {
    if let Some(f) = child(font, "family") {
        f.set_attr("val", &value.to_string());
        return;
    }
    let prefix = font.name.strip_suffix("font").unwrap_or_default();
    let mut f = Node {
        name: format!("{prefix}family"),
        attrs: Vec::new(),
        children: Vec::new(),
    };
    f.set_attr("val", &value.to_string());
    font.children.push(Child::Node(f));
}

/// `styles.xml` with the protection of its cell formats noted in their fonts. `None` when
/// all are as usual.
pub(super) fn mark(xml: &str) -> Option<String> {
    if !xml.contains("protection") {
        return None;
    }
    let mut root = element(xml)?;
    let mut fonts: Vec<Node> = child(&mut root, "fonts")?.nodes().cloned().collect();
    let mut marked: Vec<((usize, u32), usize)> = Vec::new();
    for xf in child(&mut root, "cellXfs")?.nodes_mut() {
        let kind = kind(xf);
        if kind == 0 {
            continue;
        }
        let key = (number(xf, "fontId").unwrap_or(0) as usize, kind);
        let at = match marked.iter().find(|(k, _)| *k == key) {
            Some((_, at)) => *at,
            None => {
                let mut font = fonts.get(key.0)?.clone();
                let family = Some(family(&font)).filter(|f| *f < STEP).unwrap_or(2);
                set_family(&mut font, family + kind * STEP);
                fonts.push(font);
                marked.push((key, fonts.len() - 1));
                fonts.len() - 1
            }
        };
        xf.set_attr("fontId", &at.to_string());
    }
    if marked.is_empty() {
        return None;
    }
    set_fonts(&mut root, fonts)?;
    Some(document(&root))
}

/// The `styles.xml` the engine wrote with the noted protection back in the cell formats and
/// the fonts as they were. `None` when it cannot be read.
pub(super) fn unmark(xml: &str) -> Option<String> {
    let mut root = element(xml)?;
    let mut fonts: Vec<Node> = Vec::new();
    // for each font its new place and the protection it stood for
    let mut places = Vec::new();
    for font in child(&mut root, "fonts")?.nodes() {
        let mut font = font.clone();
        let (kind, family) = (family(&font) / STEP, family(&font) % STEP);
        if kind > 0 {
            set_family(&mut font, family);
            if let Some(at) = fonts.iter().position(|f| *f == font) {
                places.push((at, kind));
                continue;
            }
        }
        places.push((fonts.len(), kind));
        fonts.push(font);
    }
    set_fonts(&mut root, fonts)?;
    for list in ["cellStyleXfs", "cellXfs"] {
        for xf in child(&mut root, list)?.nodes_mut() {
            let Some(&(at, kind)) = places.get(number(xf, "fontId")? as usize) else {
                continue;
            };
            xf.set_attr("fontId", &at.to_string());
            if kind == 0 || list != "cellXfs" {
                continue;
            }
            let mut p = Node {
                name: "protection".to_owned(),
                attrs: Vec::new(),
                children: Vec::new(),
            };
            if kind & 1 != 0 {
                p.set_attr("locked", "0");
            }
            if kind & 2 != 0 {
                p.set_attr("hidden", "1");
            }
            xf.set_attr("applyProtection", "1");
            xf.children.push(Child::Node(p));
        }
    }
    Some(document(&root))
}

fn set_fonts(root: &mut Node, fonts: Vec<Node>) -> Option<()> {
    let list = child(root, "fonts")?;
    list.set_attr("count", &fonts.len().to_string());
    list.children = fonts.into_iter().map(Child::Node).collect();
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLES: &str = r#"<styleSheet xmlns="m"><fonts count="1"><font><sz val="11"/><family val="2"/></font></fonts><cellStyleXfs><xf fontId="0"/></cellStyleXfs><cellXfs><xf fontId="0"/><xf fontId="0" applyProtection="1"><protection locked="0"/></xf><xf fontId="0" applyProtection="1"><alignment wrapText="1"/><protection locked="0" hidden="1"/></xf></cellXfs></styleSheet>"#;

    #[test]
    fn issue_88_noted_protection_comes_back_and_adds_no_fonts() {
        let marked = mark(STYLES).unwrap();
        assert!(marked.contains(r#"<fonts count="3">"#), "{marked}");
        assert!(marked.contains(r#"<family val="1002"/>"#), "{marked}");
        assert!(marked.contains(r#"<family val="3002"/>"#), "{marked}");
        // the engine drops the elements
        let saved = marked
            .replace(r#"<protection locked="0"/>"#, "")
            .replace(r#"<protection locked="0" hidden="1"/>"#, "")
            .replace(r#" applyProtection="1""#, "");
        let back = unmark(&saved).unwrap();
        let same = |xml: &str| element(xml).unwrap();
        assert_eq!(same(&back), same(STYLES));
    }

    #[test]
    fn nothing_to_note_or_broken_styles() {
        let plain = STYLES
            .replace("locked=\"0\"", "locked=\"1\"")
            .replace("hidden=\"1\"", "hidden=\"false\"");
        assert_eq!(mark(&plain), None);
        assert_eq!(mark(&STYLES[..STYLES.len() - 20]), None);
        // a font that does not exist
        assert_eq!(mark(&STYLES.replace("fontId=\"0\"", "fontId=\"7\"")), None);
        assert_eq!(unmark("<styleSheet/>"), None);
    }
}
