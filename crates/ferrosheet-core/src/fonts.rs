//! Shared font fallback chain used by both the desktop UI and the PDF exporter.
//!
//! Starts with the embedded primary font (`Ubuntu-Light`) and a small embedded symbol
//! fallback (`FerrosheetSymbols.ttf`, a ~94 KB subset of DejaVu Sans 2.37) that covers
//! arrows, math operators, box drawing, block elements, geometric shapes, currency,
//! common dingbats and `U+FFFD`. System fonts (for CJK, Arabic, Hebrew and other
//! scripts) are discovered lazily with `fontdb` only when a sheet actually contains
//! characters the embedded chain cannot render.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use fontdb::{Database, Source, Style, Weight};
use skrifa::{FontRef, GlyphId, MetadataProvider};

use crate::Sheet;

/// Embedded primary font (same bytes egui uses by default).
pub const PRIMARY_FONT_NAME: &str = "Ubuntu-Light";
pub const PRIMARY_FONT: &[u8] = epaint_default_fonts::UBUNTU_LIGHT;

/// Embedded symbol fallback font (~94 KB subset of DejaVu Sans 2.37, Bitstream Vera / Public Domain).
pub const FALLBACK_FONT_NAME: &str = "FerrosheetSymbols";
pub const FALLBACK_FONT: &[u8] = include_bytes!("../assets/fonts/FerrosheetSymbols.ttf");

/// Raw TrueType/OpenType bytes, either statically embedded or loaded from disk.
#[derive(Clone)]
pub enum FontBytes {
    Static(&'static [u8]),
    Owned(Arc<Vec<u8>>),
}

impl FontBytes {
    pub fn as_slice(&self) -> &[u8] {
        match self {
            FontBytes::Static(b) => b,
            FontBytes::Owned(b) => b.as_slice(),
        }
    }

    pub(crate) fn to_krilla_data(&self) -> krilla::Data {
        match self {
            FontBytes::Static(b) => (*b).into(),
            FontBytes::Owned(b) => Arc::clone(b).into(),
        }
    }
}

impl std::fmt::Debug for FontBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontBytes({} bytes)", self.as_slice().len())
    }
}

/// One font face in the fallback chain.
#[derive(Clone, Debug)]
pub struct FontFace {
    pub name: String,
    pub data: FontBytes,
    /// Face index inside a TrueType collection (`.ttc`); `0` for standalone `.ttf`/`.otf`.
    pub index: u32,
}

impl FontFace {
    pub fn from_static(name: impl Into<String>, data: &'static [u8]) -> Self {
        Self {
            name: name.into(),
            data: FontBytes::Static(data),
            index: 0,
        }
    }

    pub fn from_owned(name: impl Into<String>, data: Arc<Vec<u8>>, index: u32) -> Self {
        Self {
            name: name.into(),
            data: FontBytes::Owned(data),
            index,
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        self.data.as_slice()
    }

    /// Whether this face has a real glyph (not `.notdef`) for `ch`.
    pub fn has_glyph(&self, ch: char) -> bool {
        let Ok(font) = FontRef::from_index(self.as_slice(), self.index) else {
            return false;
        };
        font_has_glyph(&font, ch)
    }
}

/// Ordered list of fonts tried from first to last when rendering text.
#[derive(Clone, Debug)]
pub struct FontChain {
    faces: Vec<FontFace>,
    /// System font faces already added, to avoid duplicates.
    loaded_sources: HashSet<(PathBuf, u32)>,
    /// Characters no installed font on this machine could cover.
    unresolvable: HashSet<char>,
}

impl Default for FontChain {
    fn default() -> Self {
        Self::embedded()
    }
}

impl FontChain {
    /// The embedded chain: primary UI font followed by the embedded symbol/script fallback.
    pub fn embedded() -> Self {
        Self {
            faces: vec![
                FontFace::from_static(PRIMARY_FONT_NAME, PRIMARY_FONT),
                FontFace::from_static(FALLBACK_FONT_NAME, FALLBACK_FONT),
            ],
            loaded_sources: HashSet::new(),
            unresolvable: HashSet::new(),
        }
    }

    /// All fonts in fallback order (primary first).
    pub fn faces(&self) -> &[FontFace] {
        &self.faces
    }

    /// Fallback fonts after the primary font (to append to egui's font families).
    pub fn fallback_faces(&self) -> &[FontFace] {
        self.faces.get(1..).unwrap_or(&[])
    }

    /// Index of the first font in the chain that has a glyph for `ch`.
    pub fn font_index(&self, ch: char) -> Option<usize> {
        self.faces.iter().position(|f| f.has_glyph(ch))
    }

    /// Whether any font currently in the chain has a glyph for `ch`.
    pub fn covers(&self, ch: char) -> bool {
        self.font_index(ch).is_some()
    }

    /// Loads system fallback fonts for any characters in `text` not yet covered.
    /// Returns `true` if at least one new font was added to the chain.
    pub fn extend_for_text(&mut self, text: &str) -> bool {
        self.extend_for_chars(text.chars())
    }

    /// Loads system fallback fonts for any characters in `sheet` not yet covered.
    /// Returns `true` if at least one new font was added to the chain.
    pub fn extend_for_sheet(&mut self, sheet: &Sheet) -> bool {
        self.extend_for_chars(sheet.non_ascii_chars())
    }

    /// Loads system fallback fonts for any characters in `chars` not yet covered.
    /// Returns `true` if at least one new font was added to the chain.
    pub fn extend_for_chars(&mut self, chars: impl IntoIterator<Item = char>) -> bool {
        let mut missing: BTreeSet<char> = BTreeSet::new();
        for ch in chars {
            if is_ignorable(ch) || self.unresolvable.contains(&ch) || missing.contains(&ch) {
                continue;
            }
            if !self.covers(ch) {
                missing.insert(ch);
            }
        }
        if missing.is_empty() {
            return false;
        }

        let db = system_font_db();
        let mut added = false;
        let mut file_cache: HashMap<PathBuf, Option<Arc<Vec<u8>>>> = HashMap::new();
        let mut tried: HashSet<(PathBuf, u32)> = self.loaded_sources.clone();

        // 1. Check well-known sans-serif / CJK / symbol fallback families first.
        for &family in PREFERRED_SYSTEM_FAMILIES {
            if missing.is_empty() {
                break;
            }
            for face in db.faces() {
                if missing.is_empty() {
                    break;
                }
                if face.style != Style::Normal || !is_regular_weight(face.weight) {
                    continue;
                }
                if !face
                    .families
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(family))
                {
                    continue;
                }
                if self.try_add_system_face(face, &mut missing, &mut file_cache, &mut tried) {
                    added = true;
                }
            }
        }

        // 2. If characters are still missing, scan remaining regular upright system fonts.
        if !missing.is_empty() {
            for face in db.faces() {
                if missing.is_empty() {
                    break;
                }
                if face.style != Style::Normal || !is_regular_weight(face.weight) {
                    continue;
                }
                if self.try_add_system_face(face, &mut missing, &mut file_cache, &mut tried) {
                    added = true;
                }
            }
        }

        // Remember characters that no installed font could cover so we don't rescan.
        self.unresolvable.extend(missing);
        added
    }

    fn try_add_system_face(
        &mut self,
        face: &fontdb::FaceInfo,
        missing: &mut BTreeSet<char>,
        file_cache: &mut HashMap<PathBuf, Option<Arc<Vec<u8>>>>,
        tried: &mut HashSet<(PathBuf, u32)>,
    ) -> bool {
        let Source::File(path) = &face.source else {
            return false;
        };
        let key = (path.clone(), face.index);
        if !tried.insert(key.clone()) {
            return false;
        }
        let bytes = file_cache
            .entry(path.clone())
            .or_insert_with(|| std::fs::read(path).ok().map(Arc::new));
        let Some(data) = bytes.as_ref() else {
            return false;
        };
        let Ok(font_ref) = FontRef::from_index(data, face.index) else {
            return false;
        };
        if !missing.iter().any(|&ch| font_has_glyph(&font_ref, ch)) {
            return false;
        }
        // Verify krilla can also parse this font face so screen and PDF stay in sync.
        let krilla_data: krilla::Data = Arc::clone(data).into();
        if krilla::text::Font::new(krilla_data, face.index).is_none() {
            return false;
        }

        let family = face
            .families
            .first()
            .map(|(n, _)| n.as_str())
            .unwrap_or("system");
        let name = format!("sys-{}-{}", self.faces.len(), family);
        self.faces
            .push(FontFace::from_owned(name, Arc::clone(data), face.index));
        self.loaded_sources.insert(key);
        missing.retain(|&ch| !font_has_glyph(&font_ref, ch));
        true
    }
}

/// Curated regular system fallback families checked before a full scan.
const PREFERRED_SYSTEM_FAMILIES: &[&str] = &[
    // Windows
    "Segoe UI Symbol",
    "Segoe UI",
    "Yu Gothic UI",
    "Yu Gothic",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "Malgun Gothic",
    "Nirmala UI",
    "Leelawadee UI",
    "MS Gothic",
    // Linux / cross-platform
    "Noto Sans CJK JP",
    "Noto Sans CJK SC",
    "Noto Sans CJK KR",
    "Noto Sans CJK TC",
    "Noto Sans",
    "Noto Sans Symbols",
    "Noto Sans Symbols 2",
    "Noto Sans Math",
    "Noto Sans Arabic",
    "Noto Sans Hebrew",
    "Noto Sans Devanagari",
    "Droid Sans Fallback",
    // macOS
    "Hiragino Sans",
    "PingFang SC",
    "Apple SD Gothic Neo",
    "Arial Unicode MS",
    "Liberation Sans",
    "FreeSans",
];

fn is_regular_weight(w: Weight) -> bool {
    (350..=500).contains(&w.0)
}

fn is_ignorable(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{200B}'..='\u{200F}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{E0100}'..='\u{E01EF}'
        )
}

pub(crate) fn font_has_glyph(font: &FontRef<'_>, ch: char) -> bool {
    font.charmap()
        .map(ch)
        .is_some_and(|gid| gid != GlyphId::NOTDEF)
}

fn system_font_db() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();
        db
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_chain_covers_all_required_symbol_groups() {
        let chain = FontChain::embedded();
        let groups: &[(&str, &str)] = &[
            ("arrows", "← → ↑ ↓ ↔ ⇒"),
            ("math", "≤ ≥ ≠ ≈ ∑ √ ∞ ±"),
            ("symbols", "✓ ✗ ★ ☎ © ® ™ € £ ¥ §"),
            ("box drawing / shapes", "─ │ ┌ ■ ● ▲"),
            ("accents", "ä ö ü ß é ñ ç ł"),
        ];
        for &(name, text) in groups {
            for ch in text.chars().filter(|c| !c.is_whitespace()) {
                assert!(
                    chain.covers(ch),
                    "embedded chain missing {ch:?} (U+{:04X}) in group {name}",
                    ch as u32
                );
            }
        }
    }

    #[test]
    fn primary_font_handles_ascii_and_fallback_handles_arrow() {
        let chain = FontChain::embedded();
        assert_eq!(chain.font_index('A'), Some(0));
        assert_eq!(chain.font_index('ä'), Some(0));
        assert_eq!(chain.font_index('→'), Some(1));
    }

    #[test]
    fn extend_for_covered_text_does_not_add_system_fonts() {
        let mut chain = FontChain::embedded();
        let before = chain.faces().len();
        assert!(!chain.extend_for_text("Halbtags → Ganztags ✓ ≤ ≥"));
        assert_eq!(chain.faces().len(), before);
    }
}
