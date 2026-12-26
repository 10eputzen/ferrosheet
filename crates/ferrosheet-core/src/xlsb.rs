//! Cell formats, merged cells, column widths and row heights of `.xlsb` files (Excel's
//! binary workbook). calamine reads the values only, so this walks the records itself.

use std::collections::HashMap;
use std::io::{BufReader, Read};
use std::path::Path;

use regex::Regex;

use crate::layout::{Layout, chars_to_px, points_to_px};
use crate::numfmt::builtin;
use crate::sheet::FileStyles;
use crate::styles::Palette;
use crate::xls::indexed_color;
use crate::{CellPos, CellStyle, HAlign};

type Zip = zip::ZipArchive<BufReader<std::fs::File>>;

/// Records longer than this are skipped unread (no record read here comes close).
const MAX_RECORD: usize = 1 << 20;

/// What an `.xlsb` sheet looks like beyond its values.
#[derive(Default)]
pub(crate) struct XlsbLook {
    pub styles: FileStyles,
    pub merges: Vec<(CellPos, CellPos)>,
    pub layout: Layout,
}

/// The look of the sheet called `name`, for a sheet of `rows` × `cols` cells. `None`
/// when the file cannot be read.
pub(crate) fn read(path: &Path, name: &str, rows: u32, cols: u32) -> Option<XlsbLook> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).ok()?;
    let part = sheet_part(&mut zip, name)?;
    let theme = part_text(&mut zip, "xl/theme/theme1.xml")
        .map(|t| theme_colors(&t))
        .unwrap_or_else(|| DEFAULT_THEME.to_vec());
    let styles = zip
        .by_name("xl/styles.bin")
        .ok()
        .map(|p| Styles::read(p, &theme))
        .unwrap_or_default();
    let entry = zip.by_name(&part).ok()?;
    Some(styles.sheet(entry, rows, cols))
}

fn part_text(zip: &mut Zip, name: &str) -> Option<String> {
    let mut s = String::new();
    zip.by_name(name)
        .ok()?
        .take(16 << 20)
        .read_to_string(&mut s)
        .ok()?;
    Some(s)
}

/// The zip entry of the sheet called `name`, from the workbook's sheet list and its
/// relationships.
fn sheet_part(zip: &mut Zip, name: &str) -> Option<String> {
    let rels = part_text(zip, "xl/_rels/workbook.bin.rels")?;
    let attr = crate::frozen::attr;
    let targets: HashMap<String, String> = Regex::new(r"<(?:\w+:)?Relationship\b[^>]*>")
        .ok()?
        .find_iter(&rels)
        .filter_map(|m| Some((attr(m.as_str(), "Id")?, attr(m.as_str(), "Target")?)))
        .collect();
    let path = {
        let mut buf = Vec::new();
        let mut records = Records::new(zip.by_name("xl/workbook.bin").ok()?);
        loop {
            // BrtBundleSh: state, tab id, relationship id, name
            if records.next(&mut buf)? != 0x009C {
                continue;
            }
            let mut at = 8;
            let Some(rel) = wide_string(&buf, &mut at) else {
                continue;
            };
            if wide_string(&buf, &mut at).as_deref() == Some(name) {
                let target = targets.get(&rel)?;
                break match target.strip_prefix('/') {
                    Some(abs) => abs.to_owned(),
                    None => format!("xl/{target}"),
                };
            }
        }
    };
    // zip names are matched exactly; fall back to any case
    if zip.index_for_name(&path).is_some() {
        return Some(path);
    }
    zip.file_names()
        .flatten()
        .find(|n| n.eq_ignore_ascii_case(&path))
        .map(|n| n.into_owned())
}

/// An `XLWideString` at `*at` (length in characters, then UTF-16); moves `at` past it.
fn wide_string(b: &[u8], at: &mut usize) -> Option<String> {
    let n = u32_at(b, *at)? as usize;
    let bytes = b.get(*at + 4..(*at + 4).checked_add(n.checked_mul(2)?)?)?;
    *at += 4 + bytes.len();
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Reads the records of a part one by one.
struct Records<R> {
    r: BufReader<R>,
}

impl<R: Read> Records<R> {
    fn new(r: R) -> Self {
        Records {
            r: BufReader::new(r),
        }
    }

    fn byte(&mut self) -> Option<u8> {
        let mut b = [0u8];
        self.r.read_exact(&mut b).ok()?;
        Some(b[0])
    }

    /// The next record's type, its body in `buf`; `None` at the end or when cut off.
    fn next(&mut self, buf: &mut Vec<u8>) -> Option<u16> {
        loop {
            let b = self.byte()?;
            let typ = if b & 0x80 != 0 {
                u16::from(b & 0x7F) | (u16::from(self.byte()? & 0x7F) << 7)
            } else {
                u16::from(b)
            };
            let mut len = 0usize;
            for i in 0..4 {
                let b = self.byte()?;
                len |= usize::from(b & 0x7F) << (7 * i);
                if b & 0x80 == 0 {
                    break;
                }
            }
            if len > MAX_RECORD {
                std::io::copy(&mut (&mut self.r).take(len as u64), &mut std::io::sink()).ok()?;
                continue;
            }
            buf.resize(len, 0);
            self.r.read_exact(buf).ok()?;
            return Some(typ);
        }
    }
}

/// A `BrtColor` (8 bytes) as RGB; `None` for automatic colours.
fn color(b: &[u8], theme: &[[u8; 3]]) -> Option<[u8; 3]> {
    let b = b.get(..8)?;
    let tint = f64::from(i16::from_le_bytes([b[2], b[3]])) / 32767.0;
    let rgb = match b[0] >> 1 {
        1 => indexed_color(u32::from(b[1]))?,
        2 => [b[4], b[5], b[6]],
        3 => *theme.get(usize::from(b[1]))?,
        _ => return None,
    };
    Some(if tint == 0.0 { rgb } else { tinted(rgb, tint) })
}

/// Excel's tint: luminance towards black (negative) or white (positive).
fn tinted(rgb: [u8; 3], tint: f64) -> [u8; 3] {
    let [r, g, b] = rgb.map(|c| f64::from(c) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let (h, s) = if max == min {
        (0.0, 0.0)
    } else {
        let d = max - min;
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        (h / 6.0, s)
    };
    let l = if tint < 0.0 {
        l * (1.0 + tint)
    } else {
        l * (1.0 - tint) + tint
    }
    .clamp(0.0, 1.0);
    let hue = |p: f64, q: f64, mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        (
            hue(p, q, h + 1.0 / 3.0),
            hue(p, q, h),
            hue(p, q, h - 1.0 / 3.0),
        )
    };
    [r, g, b].map(|c| (c * 255.0).round() as u8)
}

/// The theme's colours in the order Excel numbers them.
fn theme_colors(xml: &str) -> Vec<[u8; 3]> {
    const NAMES: [&str; 12] = [
        "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink",
    ];
    NAMES
        .iter()
        .zip(DEFAULT_THEME)
        .map(|(name, default)| {
            let re = Regex::new(&format!(
                r#"<(?:\w+:)?{name}>[^<]*<(?:\w+:)?(?:srgbClr\s[^>]*val|sysClr\s[^>]*lastClr)="([0-9A-Fa-f]{{6}})""#
            ))
            .expect("valid regex");
            re.captures(xml)
                .and_then(|c| u32::from_str_radix(&c[1], 16).ok())
                .map_or(default, |v| [(v >> 16) as u8, (v >> 8) as u8, v as u8])
        })
        .collect()
}

/// Office's default theme colours, in Excel's numbering.
const DEFAULT_THEME: [[u8; 3]; 12] = [
    [0xFF, 0xFF, 0xFF],
    [0x00, 0x00, 0x00],
    [0xEE, 0xEC, 0xE1],
    [0x1F, 0x49, 0x7D],
    [0x4F, 0x81, 0xBD],
    [0xC0, 0x50, 0x4D],
    [0x9B, 0xBB, 0x59],
    [0x80, 0x64, 0xA2],
    [0x4B, 0xAC, 0xC6],
    [0xF7, 0x96, 0x46],
    [0x00, 0x00, 0xFF],
    [0x80, 0x00, 0x80],
];

struct Font {
    /// Twips (1/20 point).
    height: u16,
    italic: bool,
    bold: bool,
    color: Option<[u8; 3]>,
}

#[derive(Default)]
struct Styles {
    /// Look and number format code of each cell format (`BrtXF` in the cell formats list).
    looks: Vec<(CellStyle, String)>,
}

impl Styles {
    fn read(part: impl Read, theme: &[[u8; 3]]) -> Styles {
        let mut fonts: Vec<Font> = Vec::new();
        let mut fills: Vec<Option<[u8; 3]>> = Vec::new();
        let mut xfs: Vec<(u16, u16, Option<HAlign>, u16)> = Vec::new();
        let mut formats: HashMap<u16, String> = HashMap::new();
        let mut in_cell_xfs = false;
        let mut buf = Vec::new();
        let mut records = Records::new(part);
        while let Some(typ) = records.next(&mut buf) {
            match typ {
                0x002C => {
                    // BrtFmt
                    if let (Some(id), Some(n)) = (u16_at(&buf, 0), u32_at(&buf, 2))
                        && let Some(code) = buf.get(6..).and_then(|b| b.get(..n as usize * 2))
                    {
                        let units = code.as_chunks::<2>().0.iter();
                        let units: Vec<u16> = units.map(|&c| u16::from_le_bytes(c)).collect();
                        formats.insert(id, String::from_utf16_lossy(&units));
                    }
                }
                0x002B => {
                    // BrtFont
                    let Some(height) = u16_at(&buf, 0) else {
                        continue;
                    };
                    fonts.push(Font {
                        height,
                        italic: u16_at(&buf, 2).is_some_and(|f| f & 0x02 != 0),
                        bold: u16_at(&buf, 4).is_some_and(|w| w >= 600),
                        color: buf.get(12..20).and_then(|c| color(c, theme)),
                    });
                }
                0x002D => {
                    // BrtFill: pattern 1 is solid
                    let solid = u32_at(&buf, 0) == Some(1);
                    fills.push(
                        solid
                            .then(|| buf.get(4..12).and_then(|c| color(c, theme)))
                            .flatten(),
                    );
                }
                0x0269 => in_cell_xfs = true,  // BrtBeginCellXFs
                0x026A => in_cell_xfs = false, // BrtEndCellXFs
                0x002F if in_cell_xfs => {
                    // BrtXF
                    let (Some(font), Some(fill), Some(flags)) =
                        (u16_at(&buf, 4), u16_at(&buf, 6), u16_at(&buf, 12))
                    else {
                        continue;
                    };
                    let align = match flags & 0x07 {
                        1 => Some(HAlign::Left),
                        2 | 6 => Some(HAlign::Center),
                        3 => Some(HAlign::Right),
                        _ => None,
                    };
                    xfs.push((font, fill, align, u16_at(&buf, 2).unwrap_or(0)));
                }
                _ => {}
            }
        }
        let base = fonts.first().map(|f| f.height);
        let looks = xfs
            .into_iter()
            .map(|(font, fill, align, format)| {
                let mut out = CellStyle {
                    align,
                    fill: fills
                        .get(usize::from(fill))
                        .copied()
                        .flatten()
                        .filter(|&c| c != [255, 255, 255]),
                    ..CellStyle::default()
                };
                if let Some(f) = fonts.get(usize::from(font)) {
                    out.bold = f.bold;
                    out.italic = f.italic;
                    out.color = f.color.filter(|&c| c != [0, 0, 0]);
                    // the workbook's default font shows as ours, like 11 pt
                    out.size = Some(f.height / 2)
                        .filter(|&s| s > 0 && s != 110 && Some(f.height) != base)
                        .map(|s| s.min(4090));
                }
                let code = formats.get(&format).cloned();
                (out, code.unwrap_or_else(|| builtin(format).to_owned()))
            })
            .collect();
        Styles { looks }
    }

    /// Formats, merged cells and sizes from a sheet part.
    fn sheet(&self, part: impl Read, rows: u32, cols: u32) -> XlsbLook {
        let mut palette = Palette::new();
        let ids_of: Vec<u16> = self.looks.iter().map(|(s, f)| palette.id(*s, f)).collect();
        let mut ids: Vec<u16> = Vec::new();
        let mut merges = Vec::new();
        let mut layout = Layout::default();
        // default column width (1/256 of a character) and row height (twips)
        let mut default_w: Option<u32> = None;
        let mut default_h: u16 = 300;
        let mut col_infos: Vec<(u32, u32, u32)> = Vec::new();
        let mut row = 0u32;
        let mut col: Option<u32> = None;
        let mut buf = Vec::new();
        let mut records = Records::new(part);
        while let Some(typ) = records.next(&mut buf) {
            match typ {
                0x0000 => {
                    // BrtRowHdr
                    let (Some(r), Some(h), Some(&flags)) =
                        (u32_at(&buf, 0), u16_at(&buf, 8), buf.get(11))
                    else {
                        continue;
                    };
                    row = r;
                    col = None;
                    let hidden = flags & 0x10 != 0;
                    // set by hand, or grown by Excel for a bigger font (other writers
                    // store their own default height on every row)
                    let custom = flags & 0x20 != 0;
                    let diff = h.abs_diff(default_h);
                    if !hidden && (custom && diff > 1 || diff > 40) && r < rows {
                        layout.push_row(r, points_to_px(f64::from(h) / 20.0).round());
                    }
                }
                0x0001..=0x000B | 0x003E | 0x000C..=0x0013 => {
                    // cells: the format in the low 24 bits; the short forms (Excel
                    // 2010 and later) leave out the column, it follows the last one
                    let short = (0x000C..=0x0013).contains(&typ);
                    let c = if short {
                        col.map_or(0, |c: u32| c.saturating_add(1))
                    } else {
                        let Some(c) = u32_at(&buf, 0) else { continue };
                        c
                    };
                    col = Some(c);
                    let Some(xf) = u32_at(&buf, if short { 0 } else { 4 }) else {
                        continue;
                    };
                    let id = ids_of
                        .get((xf & 0x00FF_FFFF) as usize)
                        .copied()
                        .unwrap_or(0);
                    if id != 0 && row < rows && c < cols {
                        if ids.is_empty() {
                            ids = vec![0; rows as usize * cols as usize];
                        }
                        ids[row as usize * cols as usize + c as usize] = id;
                    }
                }
                0x01E5 => {
                    // BrtWsFmtInfo
                    default_w = u32_at(&buf, 0).filter(|&w| w != u32::MAX);
                    if let Some(h) = u16_at(&buf, 6) {
                        default_h = h;
                    }
                }
                0x003C => {
                    // BrtColInfo
                    let (Some(first), Some(last), Some(w), Some(flags)) = (
                        u32_at(&buf, 0),
                        u32_at(&buf, 4),
                        u32_at(&buf, 8),
                        u16_at(&buf, 16),
                    ) else {
                        continue;
                    };
                    if flags & 0x01 == 0 {
                        col_infos.push((first, last, w));
                    }
                }
                0x00B0 => {
                    // BrtMergeCell
                    if let (Some(r0), Some(r1), Some(c0), Some(c1)) = (
                        u32_at(&buf, 0),
                        u32_at(&buf, 4),
                        u32_at(&buf, 8),
                        u32_at(&buf, 12),
                    ) && (r0, c0) != (r1, c1)
                        && r0 <= r1
                        && c0 <= c1
                    {
                        merges.push((CellPos::new(r0, c0), CellPos::new(r1, c1)));
                    }
                }
                _ => {}
            }
        }
        let px = |w: u32| chars_to_px(f64::from(w) / 256.0);
        for (first, last, w) in col_infos {
            let default = match default_w {
                Some(d) => (px(d) - px(w)).abs() <= 1.0,
                None => (px(w) - 64.0).abs() <= 1.0, // Excel's default column
            };
            if !default {
                layout.push_cols(first, last, px(w));
            }
        }
        XlsbLook {
            styles: palette.finish(ids),
            merges,
            layout: layout.finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_of_each_kind() {
        let theme = DEFAULT_THEME;
        let rgb = [0x05, 0, 0, 0, 0x12, 0x34, 0x56, 0xFF];
        assert_eq!(color(&rgb, &theme), Some([0x12, 0x34, 0x56]));
        assert_eq!(
            color(&[0x03, 16, 0, 0, 0, 0, 0, 0], &theme),
            Some([0x80, 0, 0])
        ); // indexed
        assert_eq!(color(&[0x03, 64, 0, 0, 0, 0, 0, 0], &theme), None); // system colour
        assert_eq!(
            color(&[0x07, 4, 0, 0, 0, 0, 0, 0], &theme),
            Some(DEFAULT_THEME[4])
        );
        assert_eq!(color(&[0x07, 99, 0, 0, 0, 0, 0, 0], &theme), None);
        assert_eq!(color(&[0x01, 0, 0, 0, 0, 0, 0, 0], &theme), None); // automatic
        assert_eq!(color(&[0x05, 0], &theme), None); // cut off
    }

    #[test]
    fn tints_lighten_and_darken() {
        // Excel's "Blue, Accent 1, Lighter 80 %" and "Darker 50 %"; Excel computes on a
        // coarser scale, so a channel may differ by one
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1);
        assert!(near(tinted([0x4F, 0x81, 0xBD], 0.7999), [0xDC, 0xE6, 0xF1]));
        assert!(near(
            tinted([0x4F, 0x81, 0xBD], -0.4999),
            [0x24, 0x40, 0x62]
        ));
        assert!(near(tinted([0xFF, 0xFF, 0xFF], -0.05), [0xF2, 0xF2, 0xF2]));
    }

    #[test]
    fn theme_colours_from_the_part() {
        let xml = r#"<a:clrScheme name="x"><a:dk1><a:sysClr val="windowText" lastClr="111111"/></a:dk1><a:lt1><a:srgbClr val="FEFEFE"/></a:lt1><a:accent1><a:srgbClr val="ABCDEF"/></a:accent1></a:clrScheme>"#;
        let t = theme_colors(xml);
        assert_eq!(t[0], [0xFE, 0xFE, 0xFE]);
        assert_eq!(t[1], [0x11, 0x11, 0x11]);
        assert_eq!(t[4], [0xAB, 0xCD, 0xEF]);
        assert_eq!(t[5], DEFAULT_THEME[5]);
    }

    #[test]
    fn records_with_long_types_and_lengths() {
        // type 0x0269 is written as two bytes, a length of 130 as two bytes
        let mut data = vec![0xE9, 0x04, 0x82, 0x01];
        data.extend([7u8; 130]);
        data.extend([0x2F, 0x01, 0x09]);
        data.extend([0x2B, 0x05]); // cut off
        let mut r = Records::new(&data[..]);
        let mut buf = Vec::new();
        assert_eq!(r.next(&mut buf), Some(0x0269));
        assert_eq!(buf.len(), 130);
        assert_eq!(r.next(&mut buf), Some(0x002F));
        assert_eq!(buf, [9]);
        assert_eq!(r.next(&mut buf), None);
    }

    fn record(out: &mut Vec<u8>, typ: u8, body: &[u8]) {
        out.extend([typ, body.len() as u8]);
        out.extend_from_slice(body);
    }

    #[test]
    fn issue_103_number_formats_are_read() {
        let mut part = Vec::new();
        let code = "0.0 \"kg\"";
        let mut fmt = 170u16.to_le_bytes().to_vec();
        fmt.extend((code.len() as u32).to_le_bytes());
        fmt.extend(code.encode_utf16().flat_map(u16::to_le_bytes));
        record(&mut part, 0x2C, &fmt);
        part.extend([0xE9, 0x04, 0]); // BrtBeginCellXFs
        for id in [0u8, 170, 10] {
            let mut xf = [0; 16];
            xf[2] = id;
            record(&mut part, 0x2F, &xf);
        }
        let styles = Styles::read(&part[..], &[]);
        let codes: Vec<&str> = styles.looks.iter().map(|(_, f)| f.as_str()).collect();
        assert_eq!(codes, ["", code, "0.00%"]);
    }

    #[test]
    fn short_cells_follow_the_last_column() {
        let bold = CellStyle {
            bold: true,
            ..CellStyle::default()
        };
        let styles = Styles {
            looks: vec![(CellStyle::default(), String::new()), (bold, String::new())],
        };
        let mut part = Vec::new();
        let row = |r: u32| {
            let mut b = r.to_le_bytes().to_vec();
            b.extend([0; 21]);
            b
        };
        record(&mut part, 0x00, &row(0));
        record(&mut part, 0x11, &[1, 0, 0, 0, 0, 0, 0, 0]); // short string, column 0
        record(&mut part, 0x10, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // column 1
        record(&mut part, 0x0C, &[1, 0, 0, 0]); // short blank, column 2
        record(&mut part, 0x00, &row(1));
        record(
            &mut part,
            0x05,
            &[3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ); // column 3
        record(&mut part, 0x0C, &[1, 0, 0, 0]); // column 4
        let look = styles.sheet(&part[..], 2, 5);
        let bold_at: Vec<usize> = (0..10).filter(|&i| look.styles.ids[i] != 0).collect();
        assert_eq!(bold_at, [0, 2, 8, 9]);
    }
}
