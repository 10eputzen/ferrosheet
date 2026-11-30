//! Writes laid-out pages (see [`crate::print`]) as a PDF with one embedded font.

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
use crate::print::{A4, Page, Rect, Text};

/// Space between a cell's edge and its text, as on screen.
const PAD: f32 = 3.0;
const GRID: [u8; 3] = [200, 200, 200];
const FOOTER_SIZE: f32 = 9.0;

/// The PDF of `pages`, titled `title`, with text set in `font` (TrueType or OpenType
/// data). Bold and slanted text are drawn from that one font.
pub fn write_pdf(pages: &[Page], font: &'static [u8], title: &str) -> Result<Vec<u8>, String> {
    let measure = Measure::new(font).ok_or("unusable font")?;
    let font = Font::new(font.into(), 0).ok_or("unusable font")?;
    let mut doc = Document::new();
    doc.set_metadata(Metadata::new().title(title.to_owned()));
    let settings = PageSettings::from_wh(A4.0, A4.1).ok_or("bad page size")?;
    let total = pages.len();
    for (i, page) in pages.iter().enumerate() {
        let mut p = doc.start_page_with(settings.clone());
        let mut s = p.surface();
        draw_page(&mut s, page, &font, &measure);
        // page number centred in the bottom margin
        let footer = format!("{} / {total}", i + 1);
        let w = measure.width(&footer, FOOTER_SIZE);
        let at = Point::from_xy((A4.0 - w) / 2.0, A4.1 - 28.0);
        s.set_fill(Some(fill([96, 96, 96])));
        s.draw_text(
            at,
            font.clone(),
            FOOTER_SIZE,
            &footer,
            false,
            TextDirection::Auto,
        );
        s.finish();
        p.finish();
    }
    doc.finish().map_err(|e| format!("{e:?}"))
}

fn draw_page(s: &mut Surface<'_>, page: &Page, font: &Font, measure: &Measure) {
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
        draw_text(s, t, font, measure);
    }
    s.pop();
}

fn draw_text(s: &mut Surface<'_>, t: &Text, font: &Font, measure: &Measure) {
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
    let (ascent, descent) = measure.extent(t.size);
    let line_h = t.size * 1.25;
    // one line is centred like on screen, several start at the top
    let first = if t.lines.len() > 1 {
        t.rect.y + 2.5 + ascent
    } else {
        t.rect.y + t.rect.h / 2.0 + (ascent + descent) / 2.0
    };
    for (i, line) in t.lines.iter().enumerate() {
        let w = measure.width(line, t.size);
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
        let at = Point::from_xy(x, y);
        s.draw_text(at, font.clone(), t.size, line, false, TextDirection::Auto);
        if t.italic {
            s.pop();
        }
    }
    s.set_stroke(None);
    s.pop();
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

/// Text widths and heights from the font's metrics, for aligning text in cells.
struct Measure {
    font: FontRef<'static>,
}

impl Measure {
    fn new(data: &'static [u8]) -> Option<Measure> {
        FontRef::new(data).ok().map(|font| Measure { font })
    }

    /// Width of `text` at `size` points; characters the font lacks count as its
    /// replacement glyph, which is what gets drawn.
    fn width(&self, text: &str, size: f32) -> f32 {
        let charmap = self.font.charmap();
        let metrics = self
            .font
            .glyph_metrics(Size::new(size), LocationRef::default());
        text.chars()
            .map(|ch| {
                let gid = charmap.map(ch).unwrap_or_default();
                metrics.advance_width(gid).unwrap_or(0.0)
            })
            .sum()
    }

    /// Ascent (positive) and descent (negative) at `size` points.
    fn extent(&self, size: f32) -> (f32, f32) {
        let m = self.font.metrics(Size::new(size), LocationRef::default());
        (m.ascent, m.descent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print::paginate;
    use crate::{CellPos, CellStyle, CellValue, Locale, Sheet};

    const FONT: &[u8] = epaint_default_fonts::UBUNTU_LIGHT;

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
        let pdf = write_pdf(&pages, FONT, "Test").unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Count 3"), "page tree with three pages");
    }

    #[test]
    fn no_pages_is_an_empty_document() {
        assert!(write_pdf(&[], FONT, "").unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn broken_font_is_an_error() {
        assert!(write_pdf(&pages(), b"not a font", "x").is_err());
    }

    #[test]
    fn measures_text() {
        let m = Measure::new(FONT).unwrap();
        let w = m.width("Hello", 11.0);
        assert!(w > 15.0 && w < 40.0, "width {w}");
        assert!((m.width("Hello", 22.0) - 2.0 * w).abs() < 0.01);
        let (a, d) = m.extent(11.0);
        assert!(a > 5.0 && d < 0.0);
    }
}
