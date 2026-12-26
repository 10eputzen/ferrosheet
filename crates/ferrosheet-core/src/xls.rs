//! Cell formats, column widths and row heights of `.xls` files (BIFF8, Excel 97–2003).
//! calamine reads the values and merged cells only, so this walks the records itself.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use crate::layout::{Layout, points_to_px};
use crate::numfmt::builtin;
use crate::sheet::FileStyles;
use crate::styles::Palette;
use crate::{CellStyle, HAlign};

/// Bigger workbook streams are not read for their formats (the values still open).
const MAX_STREAM: u64 = 512 << 20;

/// What an `.xls` sheet looks like beyond its values.
#[derive(Default)]
pub(crate) struct XlsLook {
    pub styles: FileStyles,
    pub layout: Layout,
}

/// The look of the sheet called `name`, for a sheet of `rows` × `cols` cells. `None`
/// when the file cannot be read, is encrypted or older than BIFF8.
pub(crate) fn read(path: &Path, name: &str, rows: u32, cols: u32) -> Option<XlsLook> {
    let mut file = cfb::open(path).ok()?;
    let stream = file.open_stream("/Workbook").ok()?;
    let mut data = Vec::new();
    stream.take(MAX_STREAM).read_to_end(&mut data).ok()?;
    let globals = Globals::read(&data)?;
    let start = globals.sheets.iter().find(|(n, _)| n == name)?.1;
    Some(globals.sheet(data.get(start..)?, rows, cols))
}

/// Records from the start of `data`: (type, body).
fn records(data: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        let head = data.get(pos..pos + 4)?;
        let typ = u16::from_le_bytes([head[0], head[1]]);
        let len = u16::from_le_bytes([head[2], head[3]]) as usize;
        let body = data.get(pos + 4..pos + 4 + len)?;
        pos += 4 + len;
        Some((typ, body))
    })
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

struct Font {
    /// Twips (1/20 point).
    height: u16,
    italic: bool,
    bold: bool,
    color: u16,
}

struct Xf {
    font: u16,
    /// Id of the number format.
    format: u16,
    align: Option<HAlign>,
    /// Colour index of a solid fill.
    fill: Option<u16>,
}

/// The workbook part before the sheets: fonts, cell formats, colours, sheet offsets.
struct Globals {
    fonts: Vec<Font>,
    xfs: Vec<Xf>,
    /// Codes of the number formats the workbook defines, by id.
    formats: HashMap<u16, String>,
    palette: Vec<[u8; 3]>,
    /// Sheet name and stream offset of its records.
    sheets: Vec<(String, usize)>,
}

impl Globals {
    fn read(data: &[u8]) -> Option<Globals> {
        let mut it = records(data);
        let (typ, bof) = it.next()?;
        if typ != 0x0809 || u16_at(bof, 0)? != 0x0600 {
            return None; // not BIFF8
        }
        let mut g = Globals {
            fonts: Vec::new(),
            xfs: Vec::new(),
            formats: HashMap::new(),
            palette: DEFAULT_PALETTE.to_vec(),
            sheets: Vec::new(),
        };
        for (typ, b) in it {
            match typ {
                0x000A => break,       // EOF
                0x002F => return None, // FILEPASS: encrypted
                0x0031 => {
                    // FONT
                    let Some(height) = u16_at(b, 0) else { continue };
                    g.fonts.push(Font {
                        height,
                        italic: u16_at(b, 2).is_some_and(|f| f & 0x02 != 0),
                        color: u16_at(b, 4).unwrap_or(0x7FFF),
                        bold: u16_at(b, 6).is_some_and(|w| w >= 600),
                    });
                }
                0x041E => {
                    // FORMAT
                    if let (Some(id), Some(n)) = (u16_at(b, 0), u16_at(b, 2))
                        && let Some(code) = characters(b, 4, n as usize)
                    {
                        g.formats.insert(id, code);
                    }
                }
                0x00E0 => {
                    // XF
                    let (Some(font), Some(&align), Some(pattern), Some(colors)) =
                        (u16_at(b, 0), b.get(6), u32_at(b, 14), u16_at(b, 18))
                    else {
                        continue;
                    };
                    g.xfs.push(Xf {
                        font,
                        format: u16_at(b, 2).unwrap_or(0),
                        align: match align & 0x07 {
                            1 => Some(HAlign::Left),
                            2 | 6 => Some(HAlign::Center),
                            3 => Some(HAlign::Right),
                            _ => None,
                        },
                        fill: (pattern >> 26 == 1).then_some(colors & 0x7F),
                    });
                }
                0x0092 => {
                    // PALETTE: replaces colours 8 and up
                    let n = u16_at(b, 0).unwrap_or(0) as usize;
                    for (i, slot) in g.palette.iter_mut().take(n).enumerate() {
                        if let Some(c) = b.get(2 + i * 4..5 + i * 4) {
                            *slot = [c[0], c[1], c[2]];
                        }
                    }
                }
                0x0085 => {
                    // BOUNDSHEET
                    if let (Some(pos), Some(name)) = (u32_at(b, 0), short_string(b, 6)) {
                        g.sheets.push((name, pos as usize));
                    }
                }
                _ => {}
            }
        }
        Some(g)
    }

    /// Colour index `icv` as RGB; `None` for the automatic colours.
    fn color(&self, icv: u16) -> Option<[u8; 3]> {
        match icv {
            0..=7 => Some(BASIC[icv as usize]),
            8..=63 => self.palette.get(icv as usize - 8).copied(),
            _ => None,
        }
    }

    /// Font `i`; font numbers skip 4.
    fn font(&self, i: u16) -> Option<&Font> {
        let i = if i >= 4 { i - 1 } else { i } as usize;
        self.fonts.get(i)
    }

    fn style(&self, xf: &Xf) -> CellStyle {
        let mut out = CellStyle {
            align: xf.align,
            fill: xf
                .fill
                .and_then(|c| self.color(c))
                .filter(|&c| c != [255, 255, 255]),
            ..CellStyle::default()
        };
        if let Some(f) = self.font(xf.font) {
            out.bold = f.bold;
            out.italic = f.italic;
            out.color = self.color(f.color).filter(|&c| c != [0, 0, 0]);
            // the workbook's default font (font 0) shows as ours, like 11 pt
            let base = self.fonts.first().map(|f| f.height);
            out.size = Some(f.height / 2)
                .filter(|&s| s > 0 && s != 110 && Some(f.height) != base)
                .map(|s| s.min(4090));
        }
        out
    }

    /// Formats and sizes from a sheet's records (`data` starts at its BOF).
    fn sheet(&self, data: &[u8], rows: u32, cols: u32) -> XlsLook {
        let mut palette = Palette::new();
        let mut looks: Vec<Option<u16>> = vec![None; self.xfs.len()];
        let mut ids: Vec<u16> = Vec::new();
        let mut layout = Layout::default();
        let mut default_h = 255u16; // twips, 12.75 pt
        // default column widths in pixels: STANDARDWIDTH, DEFCOLWIDTH (characters plus
        // padding, as LibreOffice writes it) and Excel's own
        let mut default_px: Vec<f64> = vec![64.0];
        let mut col_infos: Vec<(u16, u16, u16)> = Vec::new();
        let mut set = |r: u16, c: u16, xf: u16, ids: &mut Vec<u16>| {
            let (r, c) = (u32::from(r), u32::from(c));
            if r >= rows || c >= cols {
                return;
            }
            let Some(slot) = looks.get_mut(xf as usize) else {
                return;
            };
            let id = *slot.get_or_insert_with(|| {
                let xf = &self.xfs[xf as usize];
                let code = self.formats.get(&xf.format);
                let code = code.map_or_else(|| builtin(xf.format), String::as_str);
                palette.id(self.style(xf), code)
            });
            if id != 0 {
                if ids.is_empty() {
                    *ids = vec![0; rows as usize * cols as usize];
                }
                ids[r as usize * cols as usize + c as usize] = id;
            }
        };
        for (typ, b) in records(data).skip(1) {
            match typ {
                0x000A | 0x0809 => break, // EOF, or the next BOF of a broken sheet
                0x0201 | 0x0203 | 0x0204 | 0x0205 | 0x027E | 0x00FD | 0x0006 | 0x00D6 => {
                    if let (Some(r), Some(c), Some(xf)) = (u16_at(b, 0), u16_at(b, 2), u16_at(b, 4))
                    {
                        set(r, c, xf, &mut ids);
                    }
                }
                0x00BD | 0x00BE => {
                    // MULRK (ixfe + 4-byte value each), MULBLANK (ixfe each)
                    let step = if typ == 0x00BD { 6 } else { 2 };
                    let (Some(r), Some(first)) = (u16_at(b, 0), u16_at(b, 2)) else {
                        continue;
                    };
                    let n = b.len().saturating_sub(6) / step;
                    for i in 0..n {
                        if let Some(xf) = u16_at(b, 4 + i * step) {
                            set(r, first.saturating_add(i as u16), xf, &mut ids);
                        }
                    }
                }
                0x0225 => {
                    // DEFAULTROWHEIGHT
                    if let Some(h) = u16_at(b, 2) {
                        default_h = h;
                    }
                }
                0x0099 => default_px.extend(u16_at(b, 0).map(px_of_width)), // STANDARDWIDTH
                0x0055 => default_px.extend(u16_at(b, 0).map(|n| f64::from(n) * 7.0 + 5.0)),
                0x0208 => {
                    // ROW
                    let (Some(r), Some(h), Some(flags)) =
                        (u16_at(b, 0), u16_at(b, 6), u16_at(b, 12))
                    else {
                        continue;
                    };
                    let h = h & 0x7FFF;
                    let hidden = flags & 0x20 != 0;
                    if !hidden && h.abs_diff(default_h) > 1 {
                        layout.push_row(u32::from(r), points_to_px(f64::from(h) / 20.0).round());
                    }
                }
                0x007D => {
                    // COLINFO
                    let (Some(first), Some(last), Some(w), Some(flags)) =
                        (u16_at(b, 0), u16_at(b, 2), u16_at(b, 4), u16_at(b, 8))
                    else {
                        continue;
                    };
                    if flags & 0x01 == 0 {
                        col_infos.push((first, last, w));
                    }
                }
                _ => {}
            }
        }
        // a range up to the last column is the rest of the sheet at its default width
        default_px.extend(
            col_infos
                .iter()
                .filter(|&&(_, last, _)| last >= 255)
                .map(|&(_, _, w)| px_of_width(w)),
        );
        for (first, last, w) in col_infos {
            let px = px_of_width(w);
            if default_px.iter().all(|d| (d - px).abs() > 1.0) {
                layout.push_cols(u32::from(first), u32::from(last), px);
            }
        }
        XlsLook {
            styles: palette.finish(ids),
            layout: layout.finish(),
        }
    }
}

/// Pixels of a column width in 1/256 of a character.
fn px_of_width(w: u16) -> f64 {
    crate::layout::chars_to_px(f64::from(w) / 256.0)
}

/// A `ShortXLUnicodeString` at `at`: length byte, flags byte, characters.
fn short_string(b: &[u8], at: usize) -> Option<String> {
    characters(b, at + 1, *b.get(at)? as usize)
}

/// `n` characters after the flags byte at `at`, which tells their width.
fn characters(b: &[u8], at: usize, n: usize) -> Option<String> {
    let wide = b.get(at)? & 0x01 != 0;
    let chars = b.get(at + 1..)?;
    if wide {
        let units: Vec<u16> = chars
            .get(..n * 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        Some(String::from_utf16_lossy(&units))
    } else {
        // Latin-1
        Some(chars.get(..n)?.iter().map(|&c| char::from(c)).collect())
    }
}

/// Colour `i` of the default palette (also used by xlsb); `None` for the automatic
/// colours (64 and up).
pub(crate) fn indexed_color(i: u32) -> Option<[u8; 3]> {
    match i {
        0..=7 => Some(BASIC[i as usize]),
        8..=63 => Some(DEFAULT_PALETTE[i as usize - 8]),
        _ => None,
    }
}

/// Colours 0–7, fixed in every workbook.
const BASIC: [[u8; 3]; 8] = [
    [0x00, 0x00, 0x00],
    [0xFF, 0xFF, 0xFF],
    [0xFF, 0x00, 0x00],
    [0x00, 0xFF, 0x00],
    [0x00, 0x00, 0xFF],
    [0xFF, 0xFF, 0x00],
    [0xFF, 0x00, 0xFF],
    [0x00, 0xFF, 0xFF],
];

/// Colours 8–63 unless the workbook has its own palette.
#[rustfmt::skip]
const DEFAULT_PALETTE: [[u8; 3]; 56] = [
    [0x00, 0x00, 0x00], [0xFF, 0xFF, 0xFF], [0xFF, 0x00, 0x00], [0x00, 0xFF, 0x00],
    [0x00, 0x00, 0xFF], [0xFF, 0xFF, 0x00], [0xFF, 0x00, 0xFF], [0x00, 0xFF, 0xFF],
    [0x80, 0x00, 0x00], [0x00, 0x80, 0x00], [0x00, 0x00, 0x80], [0x80, 0x80, 0x00],
    [0x80, 0x00, 0x80], [0x00, 0x80, 0x80], [0xC0, 0xC0, 0xC0], [0x80, 0x80, 0x80],
    [0x99, 0x99, 0xFF], [0x99, 0x33, 0x66], [0xFF, 0xFF, 0xCC], [0xCC, 0xFF, 0xFF],
    [0x66, 0x00, 0x66], [0xFF, 0x80, 0x80], [0x00, 0x66, 0xCC], [0xCC, 0xCC, 0xFF],
    [0x00, 0x00, 0x80], [0xFF, 0x00, 0xFF], [0xFF, 0xFF, 0x00], [0x00, 0xFF, 0xFF],
    [0x80, 0x00, 0x80], [0x80, 0x00, 0x00], [0x00, 0x80, 0x80], [0x00, 0x00, 0xFF],
    [0x00, 0xCC, 0xFF], [0xCC, 0xFF, 0xFF], [0xCC, 0xFF, 0xCC], [0xFF, 0xFF, 0x99],
    [0x99, 0xCC, 0xFF], [0xFF, 0x99, 0xCC], [0xCC, 0x99, 0xFF], [0xFF, 0xCC, 0x99],
    [0x33, 0x66, 0xFF], [0x33, 0xCC, 0xCC], [0x99, 0xCC, 0x00], [0xFF, 0xCC, 0x00],
    [0xFF, 0x99, 0x00], [0xFF, 0x66, 0x00], [0x66, 0x66, 0x99], [0x96, 0x96, 0x96],
    [0x00, 0x33, 0x66], [0x33, 0x99, 0x66], [0x00, 0x33, 0x00], [0x33, 0x33, 0x00],
    [0x99, 0x33, 0x00], [0x99, 0x33, 0x66], [0x33, 0x33, 0x99], [0x33, 0x33, 0x33],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_stop_at_a_cut_record() {
        let data = [
            0x0A, 0x00, 0x02, 0x00, 0xAA, 0xBB, 0x31, 0x00, 0x09, 0x00, 0x01,
        ];
        let all: Vec<_> = records(&data).collect();
        assert_eq!(all, [(0x000A, &[0xAA, 0xBB][..])]);
    }

    #[test]
    fn sheet_names_in_latin1_and_utf16() {
        assert_eq!(short_string(&[2, 0, b'M', 0xE4], 0).as_deref(), Some("Mä"));
        assert_eq!(
            short_string(&[1, 1, 0x3A, 0x26], 0).as_deref(),
            Some("\u{263A}")
        );
        assert_eq!(short_string(&[5, 0, b'a'], 0), None);
    }
}
