//! Number format codes of spreadsheet files (`#,##0.00 "€"`, `0%`, …) applied to numbers.
//! Rounds like Excel: half up, on the 15 digits a spreadsheet shows.

use crate::{CellValue, Locale};

/// A parsed format code for numbers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NumFmt {
    /// One to three sections: positive, negative, zero, or by their conditions.
    sections: Vec<Section>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Section {
    condition: Option<(Op, f64)>,
    tokens: Vec<Token>,
    /// Digits before and after the point and in the exponent.
    int: usize,
    frac: usize,
    exp: usize,
    grouping: bool,
    /// Powers of ten the number is multiplied with (percent signs, trailing commas).
    scale: i32,
    /// A part for text (`@`).
    text: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Literal(String),
    /// `0`, `#` or `?`; which part it belongs to follows from its place.
    Digit(char),
    Point,
    /// `E+` (true) or `E-`.
    Exponent(bool),
    General,
}

/// More digits than this in one part are no real format.
const MAX_DIGITS: usize = 60;

impl NumFmt {
    /// `None` for the general format and for codes that are shown as it: dates (which are
    /// values of their own), fractions and what is not understood.
    pub fn parse(code: &str) -> Option<NumFmt> {
        if code.is_empty() || code.eq_ignore_ascii_case("general") {
            return None;
        }
        let mut sections = Vec::new();
        let mut rest = code.chars().peekable();
        loop {
            let (section, more) = Section::parse(&mut rest)?;
            sections.push(section);
            if !more {
                break;
            }
        }
        // the last part may be for text
        if sections.len() > 1 && (sections.len() > 3 || sections.last()?.text) {
            sections.pop();
        }
        let fits = sections.len() <= 3 && sections.iter().all(|s| !s.text);
        fits.then_some(NumFmt { sections })
    }

    /// The texts it puts around numbers.
    pub fn literals(&self) -> impl Iterator<Item = &str> {
        let tokens = self.sections.iter().flat_map(|s| &s.tokens);
        tokens.filter_map(|t| match t {
            Token::Literal(l) => Some(l.as_str()),
            _ => None,
        })
    }

    /// `n` in this format, without blanks around it. `None` when no section is for it.
    pub fn apply(&self, n: f64, locale: Locale) -> Option<String> {
        if !n.is_finite() {
            return None;
        }
        let (section, sign) = self.section(n)?;
        let mut out = String::new();
        if sign && n < 0.0 {
            out.push('-');
        }
        section.write(n.abs(), locale, &mut out);
        // blanks that stand for the width of a sign or bracket
        let trimmed = out.trim_matches(' ');
        Some(trimmed.to_owned())
    }

    /// The section for `n`, and whether it needs a minus sign for negative numbers.
    fn section(&self, n: f64) -> Option<(&Section, bool)> {
        let s = &self.sections;
        if s.iter().all(|s| s.condition.is_none()) {
            return Some(match s.len() {
                1 => (&s[0], true),
                _ if n < 0.0 => (&s[1], false),
                3 if n == 0.0 => (&s[2], false),
                _ => (&s[0], false),
            });
        }
        let last = s.len() - 1;
        // what is left over once the positive numbers have their section
        let mut only_negative = false;
        for (i, section) in s.iter().enumerate() {
            let condition = section.condition.or(match i {
                0 => Some((Op::Gt, 0.0)),
                1 if last == 2 => Some((Op::Lt, 0.0)),
                _ => None,
            });
            let Some((op, limit)) = condition else {
                return Some((section, !only_negative));
            };
            if op.holds(n, limit) {
                let negative_only = match op {
                    Op::Lt | Op::Eq => limit <= 0.0,
                    Op::Le => limit < 0.0,
                    _ => false,
                };
                return Some((section, !negative_only));
            }
            only_negative |= matches!(op, Op::Gt | Op::Ge) && limit <= 0.0;
        }
        None
    }
}

impl Op {
    fn holds(self, n: f64, limit: f64) -> bool {
        match self {
            Op::Lt => n < limit,
            Op::Le => n <= limit,
            Op::Gt => n > limit,
            Op::Ge => n >= limit,
            Op::Eq => n == limit,
            Op::Ne => n != limit,
        }
    }
}

fn condition(text: &str) -> Option<(Op, f64)> {
    let ops = [
        ("<=", Op::Le),
        (">=", Op::Ge),
        ("<>", Op::Ne),
        ("<", Op::Lt),
        (">", Op::Gt),
        ("=", Op::Eq),
    ];
    let (rest, op) = ops
        .iter()
        .find_map(|(t, op)| Some((text.strip_prefix(t)?, *op)))?;
    let limit = rest.trim().parse().ok().filter(|n: &f64| n.is_finite())?;
    Some((op, limit))
}

impl Section {
    /// Reads up to the next `;`; `true` when one was there.
    fn parse(rest: &mut std::iter::Peekable<std::str::Chars>) -> Option<(Section, bool)> {
        let mut out = Section::default();
        let mut point = false;
        let mut exponent = false;
        // commas since the last digit: grouping if another one follows, else scaling
        let mut commas = 0;
        let mut more = false;
        while let Some(c) = rest.next() {
            if !matches!(c, '0' | '#' | '?' | ',') {
                out.scale -= 3 * std::mem::take(&mut commas);
            }
            match c {
                ';' => {
                    more = true;
                    break;
                }
                '0' | '#' | '?' => {
                    if commas > 0 {
                        out.grouping = true;
                        commas = 0;
                    }
                    let count = match (exponent, point) {
                        (true, _) => &mut out.exp,
                        (_, true) => &mut out.frac,
                        _ => &mut out.int,
                    };
                    *count += 1;
                    if *count > MAX_DIGITS {
                        return None;
                    }
                    out.tokens.push(Token::Digit(c));
                }
                ',' if out.int + out.frac > 0 && !exponent => commas += 1,
                '.' if !point && !exponent => {
                    point = true;
                    out.tokens.push(Token::Point);
                }
                '"' => {
                    let mut text = String::new();
                    for c in rest.by_ref().take_while(|&c| c != '"') {
                        text.push(c);
                    }
                    out.literal(&text);
                }
                '\\' => {
                    let c = rest.next()?;
                    out.literal(c.encode_utf8(&mut [0; 4]));
                }
                // a blank as wide as the next character
                '_' => {
                    rest.next()?;
                    out.literal(" ");
                }
                // a character that fills the cell
                '*' => {
                    rest.next()?;
                }
                '%' => {
                    out.scale += 2;
                    out.literal("%");
                }
                '[' => {
                    let text: String = rest.by_ref().take_while(|&c| c != ']').collect();
                    out.bracket(&text)?;
                }
                '@' => out.text = true,
                'E' | 'e' if matches!(rest.peek(), Some('+' | '-')) && !exponent => {
                    exponent = true;
                    let plus = rest.next() == Some('+');
                    out.tokens.push(Token::Exponent(plus));
                }
                'G' | 'g' => {
                    for want in "eneral".chars() {
                        rest.next().filter(|c| c.eq_ignore_ascii_case(&want))?;
                    }
                    out.tokens.push(Token::General);
                }
                // dates and times
                'd' | 'D' | 'm' | 'M' | 'y' | 'Y' | 'h' | 'H' | 's' | 'S' | 'e' | 'E' | 'b'
                | 'B' => return None,
                // a fraction
                '/' if out.int > 0 => return None,
                c => out.literal(c.encode_utf8(&mut [0; 4])),
            }
        }
        out.scale -= 3 * commas;
        let digits = out.int + out.frac > 0;
        if exponent && (!digits || out.exp == 0) {
            return None;
        }
        if out.tokens.contains(&Token::General) && digits {
            return None;
        }
        Some((out, more))
    }

    fn literal(&mut self, text: &str) {
        match self.tokens.last_mut() {
            Some(Token::Literal(l)) => l.push_str(text),
            _ => self.tokens.push(Token::Literal(text.to_owned())),
        }
    }

    /// `[$€-407]`, `[Red]`, `[>=100]`. `None` for elapsed time and unknown ones.
    fn bracket(&mut self, text: &str) -> Option<()> {
        if let Some(currency) = text.strip_prefix('$') {
            let symbol = currency.split_once('-').map_or(currency, |(s, _)| s);
            self.literal(symbol);
            return Some(());
        }
        if text.starts_with(['<', '>', '=']) {
            self.condition = Some(condition(text)?);
            return Some(());
        }
        let name = text.to_ascii_lowercase();
        let color = [
            "black", "blue", "cyan", "green", "magenta", "red", "white", "yellow",
        ];
        let known = color.contains(&name.as_str()) || name.starts_with("color");
        known.then_some(())
    }

    /// Writes the number `n`, which is not negative.
    fn write(&self, n: f64, locale: Locale, out: &mut String) {
        let (point, group) = match locale {
            Locale::German => (',', '.'),
            Locale::Invariant => ('.', ','),
        };
        let mut number = Decimal::new(n);
        number.point += self.scale;
        let mut exponent = 0;
        if self.exp > 0 && !number.digits.is_empty() {
            // the exponent goes in steps of the digits before the point (`##0.0E+0`)
            let step = self.int.max(1) as i32;
            let fit = |n: &Decimal| (n.point - 1).div_euclid(step) * step;
            exponent = fit(&number);
            let mut rounded = number.clone();
            rounded.point -= exponent;
            rounded.round(self.frac);
            // 9.99 became 10.0
            exponent += fit(&rounded).max(0);
            number.point -= exponent;
        }
        number.round(self.frac);
        let whole = number.whole();
        let exp_digits = exponent.unsigned_abs().to_string().into_bytes();

        let (mut int, mut frac, mut exp) = (0, 0, 0);
        let mut after_point = false;
        let mut in_exponent = false;
        for t in &self.tokens {
            match t {
                Token::Literal(l) => out.push_str(l),
                Token::General => out.push_str(&CellValue::Number(n).format(locale)),
                Token::Point => {
                    // `.00` has no digit before the point to write the number with
                    if self.int == 0 {
                        out.extend(whole.iter().map(|&d| char::from(d)));
                    }
                    out.push(point);
                    after_point = true;
                }
                Token::Exponent(plus) => {
                    out.push('E');
                    if exponent < 0 {
                        out.push('-');
                    } else if *plus {
                        out.push('+');
                    }
                    in_exponent = true;
                }
                Token::Digit(kind) if in_exponent => {
                    place(*kind, exp, self.exp, &exp_digits, None, out);
                    exp += 1;
                }
                Token::Digit(kind) if after_point => {
                    match (number.fraction(frac), kind) {
                        (Some(d), _) => out.push(char::from(d)),
                        (None, '0') => out.push('0'),
                        (None, '?') => out.push(' '),
                        _ => {}
                    }
                    frac += 1;
                }
                Token::Digit(kind) => {
                    let group = self.grouping.then_some(group);
                    place(*kind, int, self.int, &whole, group, out);
                    int += 1;
                }
            }
        }
    }
}

/// Writes what belongs at the `i`-th of `count` places for the whole number `digits`; the
/// first place takes all digits there are no places for.
fn place(kind: char, i: usize, count: usize, digits: &[u8], group: Option<char>, out: &mut String) {
    let mut put = |c: char, right: usize| {
        out.push(c);
        if let Some(g) = group
            && right > 0
            && right.is_multiple_of(3)
        {
            out.push(g);
        }
    };
    // digits to the right of this place
    let right = count - 1 - i;
    if i == 0 {
        for (k, &d) in digits.iter().enumerate() {
            let after = digits.len() - 1 - k;
            if after > right {
                put(char::from(d), after);
            }
        }
    }
    match digits.len().checked_sub(right + 1) {
        Some(at) => put(char::from(digits[at]), right),
        None if kind == '0' => put('0', right),
        None if kind == '?' => out.push(' '),
        None => {}
    }
}

/// The decimal digits of a number: `0.digits × 10^point`, without zeros at either end.
#[derive(Clone, Debug)]
struct Decimal {
    digits: Vec<u8>,
    point: i32,
}

impl Decimal {
    /// `n` (not negative) with the 15 digits a spreadsheet knows.
    fn new(n: f64) -> Decimal {
        let text = format!("{n:.14e}");
        let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let mut out = Decimal {
            digits: digits.bytes().filter(u8::is_ascii_digit).collect(),
            point: exponent.parse::<i32>().unwrap_or(0) + 1,
        };
        out.trim();
        out
    }

    fn trim(&mut self) {
        while self.digits.last() == Some(&b'0') {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.point = 0;
        }
    }

    /// Rounds half up to `places` digits after the point.
    fn round(&mut self, places: usize) {
        let keep = self.point + places as i32;
        if keep < 0 {
            self.digits.clear();
        }
        let keep = keep.max(0) as usize;
        if keep < self.digits.len() {
            let up = self.digits[keep] >= b'5';
            self.digits.truncate(keep);
            if up {
                match self.digits.iter().rposition(|&d| d != b'9') {
                    Some(i) => {
                        self.digits[i] += 1;
                        self.digits.truncate(i + 1);
                    }
                    None => {
                        self.digits = vec![b'1'];
                        self.point += 1;
                    }
                }
            }
        }
        self.trim();
    }

    /// The digits before the point; none for numbers below one.
    fn whole(&self) -> Vec<u8> {
        let n = self.point.max(0) as usize;
        let digits = self.digits.iter().copied();
        digits.chain(std::iter::repeat(b'0')).take(n).collect()
    }

    /// Digit `i` after the point; `None` when only zeros are left.
    fn fraction(&self, i: usize) -> Option<u8> {
        let at = self.point + i as i32;
        if at < 0 {
            return (!self.digits.is_empty()).then_some(b'0');
        }
        self.digits.get(at as usize).copied()
    }
}

/// The code of a number format every file has without defining it.
pub(crate) fn builtin(id: u16) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        37 => "#,##0_);(#,##0)",
        38 => "#,##0_);[Red](#,##0)",
        39 => "#,##0.00_);(#,##0.00)",
        40 => "#,##0.00_);[Red](#,##0.00)",
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
        48 => "##0.0E+0",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(code: &str, n: f64) -> String {
        let f = NumFmt::parse(code).unwrap_or_else(|| panic!("{code}"));
        f.apply(n, Locale::Invariant)
            .unwrap_or_else(|| "none".into())
    }

    #[test]
    fn common_formats() {
        for (code, n, want) in [
            ("0", 2.5, "3"),
            ("0", -1.0, "-1"),
            ("0.00", 0.5, "0.50"),
            ("0.00", 1.005, "1.01"),
            ("0.00", -0.01, "-0.01"),
            ("0.00", 1e15, "1000000000000000.00"),
            ("#,##0", 1234567.0, "1,234,567"),
            ("#,##0", 0.0, "0"),
            ("#,##0.00", 999.995, "1,000.00"),
            ("#,##0.00", 1811.54, "1,811.54"),
            ("#,##0.00 \"€\"", -1811.54, "-1,811.54 €"),
            ("#,##0.00\\ [$€-407]", 5.0, "5.00 €"),
            ("[$$-409]#,##0.00", 5.0, "$5.00"),
            ("[$CHF-de-CH] 0", 5.0, "CHF 5"),
            ("0%", 0.25, "25%"),
            ("0.0%", 0.12345, "12.3%"),
            ("0%", 0.285, "29%"),
            ("#", 0.0, ""),
            ("#.##", 0.5, ".5"),
            ("#.##", 3.0, "3."),
            (".00", 12.5, "12.50"),
            ("0.0?", 1.5, "1.5"),
            ("00000", 42.0, "00042"),
            ("0,000", 42.0, "0,042"),
            ("000-00-0000", 123456789.0, "123-45-6789"),
            ("0 \"km\"", 7.0, "7 km"),
            ("0.0,,\" M\"", 12_345_678.0, "12.3 M"),
            ("#,##0,", 1_234_567.0, "1,235"),
        ] {
            assert_eq!(show(code, n), want, "{code} {n}");
        }
    }

    #[test]
    fn sections_and_conditions() {
        let red = "#,##0.00;[Red]-#,##0.00";
        assert_eq!(show(red, -3.0), "-3.00");
        assert_eq!(show("0;(0)", -3.0), "(3)");
        assert_eq!(show("0;(0)", 0.0), "0");
        assert_eq!(show("0;-0;\"none\"", 0.0), "none");
        assert_eq!(show("0;;", -3.0), "");
        assert_eq!(show(";;;", 3.0), "");
        for id in [41, 42, 43, 44] {
            let dollar = if id % 2 == 0 { "$" } else { "" };
            let cents = if id > 42 { ".00" } else { "" };
            let code = builtin(id);
            assert_eq!(
                show(code, 1234.0).replace(' ', ""),
                format!("{dollar}1,234{cents}")
            );
            assert_eq!(show(code, 0.0).replace(' ', ""), format!("{dollar}-"));
            assert!(show(code, -1.0).ends_with(')'), "{code}");
        }
        let big = "[>=1000]0.0,\"k\";0";
        assert_eq!(show(big, 1500.0), "1.5k");
        assert_eq!(show(big, 15.0), "15");
        assert_eq!(show(big, -15.0), "-15");
        assert_eq!(show("[>=0]0;-0", -2.0), "-2");
        assert_eq!(show("[>0]0;[<0](0);\"-\"", 0.0), "-");
        assert_eq!(show("[<0]\"minus \"0;0", -2.0), "minus 2");
        assert_eq!(show("[=1]0 \"day\";[=2]0 \"pair\"", 5.0), "none");
        assert_eq!(show("General\" kg\"", 2.5), "2.5 kg");
        assert_eq!(show("0.0;@", 2.0), "2.0");
    }

    #[test]
    fn exponents() {
        assert_eq!(show("0.00E+00", 12345.0), "1.23E+04");
        assert_eq!(show("0.00E+00", 0.00012345), "1.23E-04");
        assert_eq!(show("0.00E+00", 9.999), "1.00E+01");
        assert_eq!(show("0.00E+00", 0.0), "0.00E+00");
        assert_eq!(show("0E-0", 100.0), "1E2");
        assert_eq!(show("##0.0E+0", 12345.0), "12.3E+3");
        assert_eq!(show("##0.0E+0", 999_960.0), "1.0E+6");
    }

    #[test]
    fn german_separators() {
        let f = NumFmt::parse("#,##0.00 \"€\"").unwrap();
        let text = f.apply(1811.54, Locale::German);
        assert_eq!(text.as_deref(), Some("1.811,54 €"));
    }

    #[test]
    fn shown_as_general() {
        for code in [
            "",
            "General",
            "@",
            "dd.mm.yyyy",
            "[h]:mm",
            "# ?/?",
            "# ??/16",
            "0;0;0;0;0",
            "[DBNum1]0",
            "[>x]0",
            "0E+",
            "0\\",
            "Gen",
        ] {
            assert_eq!(NumFmt::parse(code), None, "{code}");
        }
        let long = "0".repeat(1000);
        assert_eq!(NumFmt::parse(&long), None);
    }

    #[test]
    fn any_code_and_number_works() {
        let mut seed = 0x5EED_u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        let parts: Vec<char> = "00##??,,..;;%%E+-\"\\_*[]$<>=@ G1€/".chars().collect();
        let numbers = [
            0.0,
            -0.0,
            1.0,
            -1.5,
            0.1,
            1e-300,
            1.7e308,
            f64::MIN_POSITIVE,
            f64::NAN,
            f64::INFINITY,
            999_999_999_999_999.9,
        ];
        let mut parsed = 0;
        for _ in 0..50_000 {
            let len = 1 + next() % 12;
            let code: String = (0..len).map(|_| parts[next() % parts.len()]).collect();
            if let Some(f) = NumFmt::parse(&code) {
                parsed += 1;
                for n in numbers {
                    f.apply(n, Locale::German);
                }
            }
        }
        assert!(parsed > 5_000, "{parsed}");
    }
}
