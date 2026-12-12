//! Writes laid-out pages (see [`crate::print`]) as a PDF using an ordered font fallback chain.

use krilla::Document;
use krilla::color::rgb;
use krilla::geom::{Path, PathBuilder, Point, Transform};
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, FillRule, Stroke};
use krilla::surface::Surface;
use krilla::text::{Font, TextDirection};
use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};

use crate::HAlign;
use crate::fonts::{FontFace, font_has_glyph};
use crate::print::{A4, Page, Rect, Text};

/// Space between a cell's edge and its text, as on screen.
const PAD: f32 = 3.0;
const GRID: [u8; 3] = [200, 200, 200];
const FOOTER_SIZE: f32 = 9.0;

/// The PDF of `pages`, titled `title`, with text set using `fonts` in fallback order
/// (TrueType or OpenType data). Bold and slanted text are drawn from those fonts.
pub fn write_pdf(pages: &[Page], fonts: &[FontFace], title: &str) -> Result<Vec<u8>, String> {
    let font_set = FontSet::new(fonts).ok_or("unusable font")?;
    let mut doc = Document::new();
    doc.set_metadata(Metadata::new().title(title.to_owned()));
    let total = pages.len();
    for (i, page) in pages.iter().enumerate() {
        let (w, h) = if page.size.0 > 0.0 && page.size.1 > 0.0 {
            page.size
        } else {
            A4
        };
        let settings = PageSettings::from_wh(w, h).ok_or("bad page size")?;
        let mut p = doc.start_page_with(settings);
        let mut s = p.surface();
        draw_page(&mut s, page, &font_set);
        // page number centred in the bottom margin
        let footer = format!("{} / {total}", i + 1);
        let fw = font_set.width(&footer, FOOTER_SIZE);
        let x = (w - fw) / 2.0;
        let y = h - 28.0;
        s.set_fill(Some(fill([96, 96, 96])));
        draw_line(&mut s, &font_set, &footer, x, y, FOOTER_SIZE);
        s.finish();
        p.finish();
    }
    doc.finish().map_err(|e| format!("{e:?}"))
}

fn draw_page(s: &mut Surface<'_>, page: &Page, fonts: &FontSet<'_>) {
    let Some(area) = rect_path(page.area) else {
        return;
    };
    s.push_clip_path(&area, &FillRule::NonZero);
    for &(r, color) in &page.fills {
        if let Some(path) = rect_path(r) {
            s.set_stroke(None);
            s.set_fill(Some(fill(color)));
            s.draw_path(&path);
        }
    }
    s.set_fill(None);
    s.set_stroke(Some(Stroke {
        paint: rgb::Color::new(GRID[0], GRID[1], GRID[2]).into(),
        width: 0.5,
        ..Default::default()
    }));
    for &r in &page.frames {
        if let Some(path) = rect_path(r) {
            s.draw_path(&path);
        }
    }
    s.set_stroke(None);
    for t in &page.texts {
        draw_text(s, t, fonts);
    }
    s.pop();
}

fn draw_text(s: &mut Surface<'_>, t: &Text, fonts: &FontSet<'_>) {
    let inner = Rect {
        x: t.rect.x + 1.0,
        y: t.rect.y + 1.0,
        w: t.rect.w - 2.0,
        h: t.rect.h - 2.0,
    };
    let Some(clip) = rect_path(inner) else {
        return;
    };
    s.push_clip_path(&clip, &FillRule::NonZero);
    s.set_fill(Some(fill(t.color)));
    // bold: the outline drawn over the fill thickens the strokes
    s.set_stroke(t.bold.then(|| Stroke {
        paint: rgb::Color::new(t.color[0], t.color[1], t.color[2]).into(),
        width: t.size * 0.04,
        ..Default::default()
    }));
    let (ascent, descent) = fonts.extent(t.size);
    let line_h = t.size * 1.25;
    // one line is centred like on screen, several start at the top
    let first = if t.lines.len() > 1 {
        t.rect.y + 2.5 + ascent
    } else {
        t.rect.y + t.rect.h / 2.0 + (ascent + descent) / 2.0
    };
    for (i, line) in t.lines.iter().enumerate() {
        let segments = fonts.segments(line);
        let seg_widths: Vec<f32> = segments
            .iter()
            .map(|seg| fonts.segment_width(seg, t.size))
            .collect();
        let w: f32 = seg_widths.iter().sum();
        let x = match t.align {
            HAlign::Left => t.rect.x + PAD,
            HAlign::Center => t.rect.x + (t.rect.w - w) / 2.0,
            HAlign::Right => t.rect.right() - PAD - w,
        };
        let y = first + i as f32 * line_h;
        if y - ascent > t.rect.bottom() {
            break;
        }
        if t.italic {
            // slant around the baseline
            s.push_transform(&Transform::from_row(1.0, 0.0, -0.2, 1.0, 0.2 * y, 0.0));
        }
        let mut cx = x;
        for (seg, seg_w) in segments.iter().zip(seg_widths) {
            let at = Point::from_xy(cx, y);
            s.draw_text(
                at,
                fonts.krilla(seg.font_idx),
                t.size,
                &seg.text,
                false,
                TextDirection::Auto,
            );
            cx += seg_w;
        }
        if t.italic {
            s.pop();
        }
    }
    s.set_stroke(None);
    s.pop();
}

fn draw_line(s: &mut Surface<'_>, fonts: &FontSet<'_>, text: &str, x: f32, y: f32, size: f32) {
    let mut cx = x;
    for seg in fonts.segments(text) {
        let seg_w = fonts.segment_width(&seg, size);
        s.draw_text(
            Point::from_xy(cx, y),
            fonts.krilla(seg.font_idx),
            size,
            &seg.text,
            false,
            TextDirection::Auto,
        );
        cx += seg_w;
    }
}

fn fill(c: [u8; 3]) -> Fill {
    Fill {
        paint: rgb::Color::new(c[0], c[1], c[2]).into(),
        opacity: NormalizedF32::ONE,
        rule: FillRule::NonZero,
    }
}

fn rect_path(r: Rect) -> Option<Path> {
    let rect = krilla::geom::Rect::from_xywh(r.x, r.y, r.w, r.h)?;
    let mut pb = PathBuilder::new();
    pb.push_rect(rect);
    pb.finish()
}

/// One contiguous run of text drawn from a single font in the fallback chain.
#[derive(Debug, PartialEq, Eq)]
struct Segment {
    font_idx: usize,
    text: String,
}

struct PdfFont<'a> {
    krilla: Font,
    skrifa: FontRef<'a>,
}

/// Ordered set of fonts for PDF text segmentation, measurement and drawing.
struct FontSet<'a> {
    fonts: Vec<PdfFont<'a>>,
    /// Fallback `(font_idx, replacement_char)` used when no font covers a character.
    replacement: (usize, char),
}

impl<'a> FontSet<'a> {
    fn new(faces: &'a [FontFace]) -> Option<FontSet<'a>> {
        if faces.is_empty() {
            return None;
        }
        let mut fonts = Vec::with_capacity(faces.len());
        for face in faces {
            let skrifa = FontRef::from_index(face.as_slice(), face.index).ok()?;
            let krilla = Font::new(face.data.to_krilla_data(), face.index)?;
            fonts.push(PdfFont { krilla, skrifa });
        }
        let replacement = fonts
            .iter()
            .position(|f| font_has_glyph(&f.skrifa, '\u{FFFD}'))
            .map(|idx| (idx, '\u{FFFD}'))
            .or_else(|| {
                fonts
                    .iter()
                    .position(|f| font_has_glyph(&f.skrifa, '?'))
                    .map(|idx| (idx, '?'))
            })
            .unwrap_or((0, '?'));
        Some(FontSet { fonts, replacement })
    }

    fn krilla(&self, idx: usize) -> Font {
        self.fonts[idx].krilla.clone()
    }

    /// Splits `text` into contiguous runs by the first font that has a glyph for each
    /// character. Uncovered characters become a visible replacement (`U+FFFD` or `?`).
    fn segments(&self, text: &str) -> Vec<Segment> {
        let mut out: Vec<Segment> = Vec::new();
        for ch in text.chars() {
            let (font_idx, draw_ch) = match self
                .fonts
                .iter()
                .position(|f| font_has_glyph(&f.skrifa, ch))
            {
                Some(idx) => (idx, ch),
                None => self.replacement,
            };
            if let Some(last) = out.last_mut()
                && last.font_idx == font_idx
            {
                last.text.push(draw_ch);
            } else {
                out.push(Segment {
                    font_idx,
                    text: String::from(draw_ch),
                });
            }
        }
        out
    }

    /// Width of one segment at `size` points, measured with its own font's metrics.
    fn segment_width(&self, seg: &Segment, size: f32) -> f32 {
        let font = &self.fonts[seg.font_idx].skrifa;
        let charmap = font.charmap();
        let metrics = font.glyph_metrics(Size::new(size), LocationRef::default());
        seg.text
            .chars()
            .map(|ch| {
                let gid = charmap.map(ch).unwrap_or_default();
                metrics.advance_width(gid).unwrap_or(0.0)
            })
            .sum()
    }

    /// Total width of `text` at `size` points across all fallback segments.
    fn width(&self, text: &str, size: f32) -> f32 {
        self.segments(text)
            .iter()
            .map(|seg| self.segment_width(seg, size))
            .sum()
    }

    /// Ascent (positive) and descent (negative) of the primary font at `size` points.
    fn extent(&self, size: f32) -> (f32, f32) {
        let m = self.fonts[0]
            .skrifa
            .metrics(Size::new(size), LocationRef::default());
        (m.ascent, m.descent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::{FontChain, PRIMARY_FONT, PRIMARY_FONT_NAME};
    use crate::print::paginate;
    use crate::{CellPos, CellStyle, CellValue, Locale, Sheet};

    fn embedded_faces() -> Vec<FontFace> {
        FontChain::embedded().faces().to_vec()
    }

    fn pages() -> Vec<Page> {
        let mut s = Sheet::from_cells(
            "S".into(),
            120,
            2,
            vec![CellValue::Text("Größe".into()); 240],
            Locale::Invariant,
        );
        let style = CellStyle {
            bold: true,
            italic: true,
            fill: Some([255, 240, 200]),
            ..Default::default()
        };
        s.set(0, 0, CellValue::Number(1.5), None, style);
        let last = CellPos::new(119, 1);
        paginate(&s, CellPos::new(0, 0), last, &[80.0, 80.0], &[15.0; 120]).unwrap()
    }

    #[test]
    fn writes_a_pdf_with_every_page() {
        let pages = pages();
        assert_eq!(pages.len(), 3);
        let pdf = write_pdf(&pages, &embedded_faces(), "Test").unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Count 3"), "page tree with three pages");
    }

    #[test]
    fn no_pages_is_an_empty_document() {
        assert!(
            write_pdf(&[], &embedded_faces(), "")
                .unwrap()
                .starts_with(b"%PDF-")
        );
    }

    #[test]
    fn broken_font_is_an_error() {
        let bad = [FontFace::from_static("broken", b"not a font")];
        assert!(write_pdf(&pages(), &bad, "x").is_err());
        assert!(write_pdf(&pages(), &[], "x").is_err());
    }

    #[test]
    fn measures_text() {
        let faces = embedded_faces();
        let fs = FontSet::new(&faces).unwrap();
        let w = fs.width("Hello", 11.0);
        assert!(w > 15.0 && w < 40.0, "width {w}");
        assert!((fs.width("Hello", 22.0) - 2.0 * w).abs() < 0.01);
        let (a, d) = fs.extent(11.0);
        assert!(a > 5.0 && d < 0.0);
    }

    #[test]
    fn segments_mixed_symbols_without_notdef_and_sums_widths() {
        let faces = embedded_faces();
        let fs = FontSet::new(&faces).unwrap();
        let samples = [
            "Halbtags → Ganztags",
            "← → ↑ ↓ ↔ ⇒",
            "≤ ≥ ≠ ≈ ∑ √ ∞ ±",
            "✓ ✗ ★ ☎ © ® ™ € £ ¥ §",
            "─ │ ┌ ■ ● ▲",
            "ä ö ü ß é ñ ç ł",
        ];

        for sample in samples {
            let segs = fs.segments(sample);
            // Every character in every segment must exist as a real glyph in its assigned font.
            for seg in &segs {
                let font = &fs.fonts[seg.font_idx].skrifa;
                for ch in seg.text.chars() {
                    assert!(
                        font_has_glyph(font, ch),
                        "segment font {} missing glyph for {ch:?}",
                        seg.font_idx
                    );
                }
            }
            // Reconstructed text must match original (no replacements needed for covered chars).
            let joined: String = segs.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(joined, sample);
            // Total width must equal the sum of segment widths.
            let sum: f32 = segs.iter().map(|s| fs.segment_width(s, 11.0)).sum();
            assert!((fs.width(sample, 11.0) - sum).abs() < 1e-4);
        }

        // Mixed string splits across primary (0) and fallback (1).
        let mixed = fs.segments("Halbtags → Ganztags");
        assert_eq!(mixed.len(), 3);
        assert_eq!(
            mixed[0],
            Segment {
                font_idx: 0,
                text: "Halbtags ".into()
            }
        );
        assert_eq!(
            mixed[1],
            Segment {
                font_idx: 1,
                text: "→".into()
            }
        );
        assert_eq!(
            mixed[2],
            Segment {
                font_idx: 0,
                text: " Ganztags".into()
            }
        );

        // Full PDF export on a sheet with all symbol groups succeeds.
        let cells: Vec<CellValue> = samples.iter().map(|&s| CellValue::Text(s.into())).collect();
        let rows = cells.len() as u32;
        let sheet = Sheet::from_cells("Symbols".into(), rows, 1, cells, Locale::Invariant);
        let pages = paginate(
            &sheet,
            CellPos::new(0, 0),
            CellPos::new(rows - 1, 0),
            &[200.0],
            &vec![18.0; rows as usize],
        )
        .unwrap();
        let pdf = write_pdf(&pages, &faces, "Symbols").unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn uncovered_character_uses_visible_replacement() {
        // Primary font alone does not have '→' or U+FFFD; it falls back to '?'.
        let single = [FontFace::from_static(PRIMARY_FONT_NAME, PRIMARY_FONT)];
        let fs_single = FontSet::new(&single).unwrap();
        let segs = fs_single.segments("a→b");
        let joined: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "a?b");
        assert!((fs_single.width("a→b", 11.0) - fs_single.width("a?b", 11.0)).abs() < 1e-4);

        // Embedded chain has U+FFFD in DejaVuSans; an unmapped Private Use char becomes U+FFFD.
        let faces = embedded_faces();
        let fs = FontSet::new(&faces).unwrap();
        let segs = fs.segments("a\u{E000}b");
        let joined: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "a\u{FFFD}b");
        assert!((fs.width("a\u{E000}b", 11.0) - fs.width("a\u{FFFD}b", 11.0)).abs() < 1e-4);
    }
}
