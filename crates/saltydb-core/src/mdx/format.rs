//! Number formatting: cell `FormattedValue` and what processes write of a
//! number (Excel-style format strings).

/// Formats a number with a format string such as `0.00`, `#,##0`, `0.0%`
/// or `General`. The reference server's default is `0.00` (no thousands separator).
pub fn format_number(n: f64, fmt: &str) -> String {
    if !n.is_finite() {
        return "#N/A".into();
    }
    let f = fmt.trim();
    if f.is_empty() || f.eq_ignore_ascii_case("general") {
        return crate::scalar::number_text(n);
    }
    // The common plain formats ("0.00", "0", "0.0000"): one formatting
    // (where it is right; otherwise rounded as below).
    if let Some(decimals) = plain_decimals(f) {
        let mut out = Vec::with_capacity(24);
        if push_fixed(&mut out, n, decimals) {
            return String::from_utf8(out).expect("digits");
        }
    }
    // Those and the ones next to them (`#,##0.00`, `0.0%`).
    let (digits, percent) = f.strip_suffix('%').map_or((f, false), |d| (d, true));
    let (digits, grouped) = digits.strip_prefix("#,##").map_or((digits, false), |d| (d, true));
    if let Some(decimals) = plain_decimals(digits) {
        let (text, shown) = rounded(n.abs(), decimals, if percent { 2 } else { 0 });
        let mut s = if n < 0.0 && shown { format!("-{text}") } else { text };
        if grouped {
            let sign = usize::from(s.starts_with('-'));
            let point = s.find('.').unwrap_or(s.len());
            let mut at = point;
            while at > sign + 3 {
                at -= 3;
                s.insert(at, ',');
            }
        }
        if percent {
            s.push('%');
        }
        return s;
    }
    Sections::parse(f, Style::Query).format(n, ".", ",")
}

/// A number as a process writes it in a format, with the decimal point and
/// the thousands separator it names.
pub fn format_in_process(n: f64, fmt: &str, decimal: &str, thousands: &str) -> String {
    Sections::parse(fmt, Style::Process).format(n, decimal, thousands)
}

/// Whose ways a format is read in: they differ in small things (a digit
/// before the point that is not asked for, the space of a `_x`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Style {
    Query,
    Process,
}

/// The sections of a format: numbers above zero, those below, zero.
struct Sections {
    list: Vec<Section>,
    style: Style,
}

/// One section: the text around the number, and how its digits are written.
#[derive(Debug, Clone, Default)]
struct Section {
    prefix: String,
    suffix: String,
    /// It has a place for a number.
    number: bool,
    /// A place for digits before the point.
    whole: bool,
    point: bool,
    min_whole: usize,
    min_fraction: usize,
    max_fraction: usize,
    grouped: bool,
    /// Thousands the number is divided by (commas after its digits).
    scale: i32,
    percent: bool,
    /// The sign a positive exponent is written with, and its digits.
    exponent: Option<(bool, usize)>,
    /// It is a date's.
    date: Option<DateFormat>,
}

/// A section that writes the number as a date: days since 30 December 1899,
/// the fraction the time of the day.
#[derive(Debug, Clone)]
struct DateFormat(Vec<DatePart>);

#[derive(Debug, Clone)]
enum DatePart {
    Text(String),
    /// A letter and how often it was written.
    Code(char, usize),
    /// Minutes (an `m` beside hours or seconds).
    Minutes(usize),
    /// Before or after noon.
    Half,
}

impl DateFormat {
    /// The date format a section is: letters of dates only, at least one,
    /// and no place for digits.
    fn parse(text: &str) -> Option<DateFormat> {
        let chars: Vec<char> = text.chars().collect();
        let mut parts: Vec<DatePart> = Vec::new();
        let mut i = 0;
        let literal = |parts: &mut Vec<DatePart>, c: &str| match parts.last_mut() {
            Some(DatePart::Text(t)) => t.push_str(c),
            _ => parts.push(DatePart::Text(c.to_string())),
        };
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            match c {
                '"' => {
                    let from = i;
                    while i < chars.len() && chars[i] != '"' {
                        i += 1;
                    }
                    literal(&mut parts, &chars[from..i].iter().collect::<String>());
                    i += 1;
                }
                '\\' => {
                    if let Some(c) = chars.get(i) {
                        literal(&mut parts, &c.to_string());
                    }
                    i += 1;
                }
                'a' | 'A' if chars[i - 1..].iter().take(5).collect::<String>().eq_ignore_ascii_case("AM/PM") => {
                    parts.push(DatePart::Half);
                    i += 4;
                }
                c if c.is_alphabetic() => {
                    let code = c.to_ascii_lowercase();
                    if !matches!(code, 'y' | 'm' | 'd' | 'h' | 'n' | 's' | 'q' | 'w') {
                        return None;
                    }
                    let from = i - 1;
                    while i < chars.len() && chars[i].to_ascii_lowercase() == code {
                        i += 1;
                    }
                    parts.push(DatePart::Code(code, i - from));
                }
                '0' | '#' | '[' | ']' => return None,
                c => literal(&mut parts, &c.to_string()),
            }
        }
        // An `m` after hours, or before seconds, is of minutes.
        let codes: Vec<usize> = (0..parts.len()).filter(|i| matches!(parts[*i], DatePart::Code(..))).collect();
        for (k, at) in codes.iter().enumerate() {
            let DatePart::Code('m', n) = parts[*at] else { continue };
            let is = |k: Option<usize>, code: char| {
                k.and_then(|k| codes.get(k)).is_some_and(|i| matches!(parts[*i], DatePart::Code(c, _) if c == code))
            };
            if is(k.checked_sub(1), 'h') || is(Some(k + 1), 's') {
                parts[*at] = DatePart::Minutes(n);
            }
        }
        parts.iter().any(|p| !matches!(p, DatePart::Text(_))).then_some(DateFormat(parts))
    }

    fn write(&self, n: f64) -> String {
        // (There is no day before the first.)
        if n <= 0.0 || n >= 3_000_000.0 {
            return String::new();
        }
        let day = n.floor() as i64;
        // 1970-01-01 is day 25569.
        let (y, m, d) = crate::time::civil_from_days(day - 25_569);
        let seconds = ((n - n.floor()) * 86_400.0).floor() as i64;
        let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        let half = self.0.iter().any(|p| matches!(p, DatePart::Half));
        let two = |n: i64, w: usize| if w >= 2 { format!("{n:02}") } else { n.to_string() };
        // (Day 1, 31 December 1899, was a Sunday.)
        let weekday = (day + 6).rem_euclid(7) as usize;
        const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let month = MONTHS[(m - 1) as usize];
        self.0
            .iter()
            .map(|p| match p {
                DatePart::Text(t) => t.clone(),
                DatePart::Half => if hour < 12 { "AM" } else { "PM" }.to_string(),
                DatePart::Minutes(w) => two(minute, *w),
                DatePart::Code('y', 1) => (day - 25_569 - crate::time::days_from_civil(y, 1, 1) + 1).to_string(),
                DatePart::Code('y', 2) => format!("{:02}", y.rem_euclid(100)),
                DatePart::Code('y', _) => format!("{y:04}"),
                DatePart::Code('m', 3) => month[..3].to_string(),
                DatePart::Code('m', w) if *w > 3 => month.to_string(),
                DatePart::Code('m', w) => two(i64::from(m), *w),
                DatePart::Code('d', 3) => DAYS[weekday][..3].to_string(),
                DatePart::Code('d', w) if *w > 3 => DAYS[weekday].to_string(),
                DatePart::Code('d', w) => two(i64::from(d), *w),
                DatePart::Code('h', w) if half => two(if hour % 12 == 0 { 12 } else { hour % 12 }, *w),
                DatePart::Code('h', w) => two(hour, *w),
                DatePart::Code('n', w) => two(minute, *w),
                DatePart::Code('s', w) => two(second, *w),
                DatePart::Code('q', _) => ((m - 1) / 3 + 1).to_string(),
                DatePart::Code(..) => (weekday + 1).to_string(),
            })
            .collect()
    }
}

impl Sections {
    fn parse(fmt: &str, style: Style) -> Sections {
        // (A `;` in quotes or after a backslash is text.)
        let mut parts = vec![String::new()];
        let mut chars = fmt.chars();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            let part = parts.last_mut().expect("one at least");
            match c {
                '"' => {
                    quoted = !quoted;
                    part.push(c);
                }
                '\\' if !quoted => {
                    part.push(c);
                    part.extend(chars.next());
                }
                ';' if !quoted => parts.push(String::new()),
                c => part.push(c),
            }
        }
        Sections { list: parts.iter().map(|p| Section::parse(p, style)).collect(), style }
    }

    fn format(&self, n: f64, decimal: &str, thousands: &str) -> String {
        if !n.is_finite() {
            return "#N/A".into();
        }
        let first = &self.list[0];
        if let Some(date) = &first.date {
            return date.write(n);
        }
        // A format without a place for the number still shows it.
        if !first.number {
            return crate::scalar::number_text(n);
        }
        if n == 0.0 {
            return self.list.get(2).unwrap_or(first).write(n, self.style, decimal, thousands).0;
        }
        if n < 0.0 {
            let (text, shown) = first.write(-n, self.style, decimal, thousands);
            // What rounds to nothing has no sign (a process writes it).
            if !shown && self.style == Style::Query {
                return text;
            }
            return match self.list.get(1) {
                // In a query the second section is the text around the
                // digits of the first.
                Some(below) if self.style == Style::Query && below.number => {
                    Section { prefix: below.prefix.clone(), suffix: below.suffix.clone(), ..first.clone() }
                        .write(-n, self.style, decimal, thousands)
                        .0
                }
                Some(below) => below.write(-n, self.style, decimal, thousands).0,
                None => format!("-{text}"),
            };
        }
        first.write(n, self.style, decimal, thousands).0
    }
}

impl Section {
    fn parse(text: &str, style: Style) -> Section {
        let mut s = Section { date: DateFormat::parse(text), ..Section::default() };
        let chars: Vec<char> = text.chars().collect();
        let place = |c: char| matches!(c, '0' | '#');
        let mut i = 0;
        // Commas not yet known to group (before a digit) or to scale.
        let mut commas = 0;
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            let literal = match c {
                '"' => {
                    let from = i;
                    while i < chars.len() && chars[i] != '"' {
                        i += 1;
                    }
                    let quoted: String = chars[from..i].iter().collect();
                    i += 1;
                    quoted
                }
                '\\' => {
                    i += 1;
                    chars.get(i - 1).map(char::to_string).unwrap_or_default()
                }
                // Room as wide as a character.
                '_' => {
                    i += 1;
                    if style == Style::Query {
                        " ".into()
                    } else {
                        String::new()
                    }
                }
                // A colour or a condition.
                '[' => {
                    while i < chars.len() && chars[i - 1] != ']' {
                        i += 1;
                    }
                    String::new()
                }
                '%' => {
                    s.percent = true;
                    "%".into()
                }
                c if place(c) && s.suffix.is_empty() => {
                    s.number = true;
                    if s.point {
                        s.max_fraction += 1;
                        if c == '0' {
                            s.min_fraction = s.max_fraction;
                        }
                    } else {
                        s.whole = true;
                        s.grouped |= commas > 0;
                        commas = 0;
                        s.min_whole += usize::from(c == '0' || s.min_whole > 0);
                    }
                    continue;
                }
                '.' if !s.point && s.suffix.is_empty() => {
                    s.number = true;
                    s.point = true;
                    s.scale += commas;
                    commas = 0;
                    continue;
                }
                ',' if s.number && s.suffix.is_empty() => {
                    commas += 1;
                    continue;
                }
                'E' | 'e' if s.number && s.exponent.is_none() && matches!(chars.get(i), Some('+' | '-')) => {
                    let plus = chars[i] == '+';
                    i += 1;
                    let from = i;
                    while i < chars.len() && place(chars[i]) {
                        i += 1;
                    }
                    s.exponent = Some((plus, i - from));
                    continue;
                }
                // A space between digits is none of the text after them.
                ' ' if s.number && s.suffix.is_empty() && chars.get(i).is_some_and(|c| place(*c)) => continue,
                c => c.to_string(),
            };
            if s.number {
                s.suffix.push_str(&literal)
            } else {
                s.prefix.push_str(&literal)
            }
        }
        s.scale += commas;
        s
    }

    /// The number (not below zero) in the section, and whether any digit of
    /// it but zeros is shown.
    fn write(&self, n: f64, style: Style, decimal: &str, thousands: &str) -> (String, bool) {
        if !self.number {
            return (format!("{}{}", self.prefix, self.suffix), n != 0.0);
        }
        let most = self.max_fraction.min(crate::scalar::MAX_DECIMALS);
        // (A process rounds to nine decimals first.)
        let n = match style {
            Style::Process if n < 1e6 => rounded(n, 9, 0).0.parse().unwrap_or(n),
            _ => n,
        };
        let shift = if self.percent { 2 } else { 0 } - 3 * self.scale;
        let (text, exponent) = match self.exponent {
            None => (rounded(n, most, shift).0, String::new()),
            Some((plus, digits)) => {
                let n = n * 10f64.powi(shift);
                let (mantissa, e) = rounded_mantissa(n, most);
                let sign = match e {
                    e if e < 0 => "-",
                    _ if plus => "+",
                    _ => "",
                };
                (mantissa, format!("E{sign}{:0digits$}", e.abs()))
            }
        };
        let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
        let shown = text.bytes().any(|b| b.is_ascii_digit() && b != b'0');
        // Digits not asked for end with the last that is none.
        let mut fraction = fraction;
        while fraction.len() > self.min_fraction && fraction.ends_with('0') {
            fraction = &fraction[..fraction.len() - 1];
        }
        let mut whole = whole.trim_start_matches('0').to_string();
        while whole.len() < self.min_whole {
            whole.insert(0, '0');
        }
        if style == Style::Query && whole.is_empty() {
            if self.whole {
                whole.push('0');
            } else if fraction.is_empty() {
                fraction = "0";
            }
        }
        let mut out = self.prefix.clone();
        for (i, c) in whole.chars().enumerate() {
            if self.grouped && i > 0 && (whole.len() - i) % 3 == 0 {
                out.push_str(thousands);
            }
            out.push(c);
        }
        if !fraction.is_empty() || (style == Style::Query && self.point && self.max_fraction == 0) {
            out.push_str(decimal);
            out.push_str(fraction);
        }
        out.push_str(&exponent);
        out.push_str(&self.suffix);
        (out, shown)
    }
}

/// The decimals of a plain format ("0", "0.00", "0.0000"), if it is one.
pub fn plain_decimals(fmt: &str) -> Option<usize> {
    match fmt.trim().strip_prefix('0')? {
        "" => Some(0),
        rest => {
            let decimals = rest.strip_prefix('.')?;
            (!decimals.is_empty() && decimals.bytes().all(|b| b == b'0')).then_some(decimals.len())
        }
    }
}

/// A number with a fixed count of decimals (right for every value): what
/// `push_fixed` is held to.
#[cfg(test)]
fn fixed_exact(n: f64, decimals: usize) -> String {
    if !n.is_finite() {
        return "#N/A".into();
    }
    let (s, shown) = rounded(n.abs(), decimals, 0);
    if n < 0.0 && shown {
        format!("-{s}")
    } else {
        s
    }
}

/// The digits of a number as it is written (the shortest that read back as
/// it), and the power of ten of the first.
fn digits_of(n: f64) -> (Vec<u8>, i32) {
    let sci = format!("{n:e}");
    let (mantissa, e) = sci.split_once('e').unwrap_or((&sci, "0"));
    (mantissa.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect(), e.parse().unwrap_or(0))
}

/// Keeps so many of a number's digits, the rest rounded, halves up; whether
/// a digit was carried out in front of them.
fn keep_digits(digits: &mut Vec<u8>, kept: usize) -> bool {
    let up = digits.get(kept).is_some_and(|d| *d >= 5);
    digits.truncate(kept);
    digits.resize(kept, 0);
    if !up {
        return false;
    }
    for d in digits.iter_mut().rev() {
        if *d < 9 {
            *d += 1;
            return false;
        }
        *d = 0;
    }
    digits.insert(0, 1);
    true
}

/// A number (not below zero) times a power of ten with a fixed count of
/// decimals, and whether any digit of it is not zero. Rounded as it is
/// written, halves away from zero: 1.005 is 1.01, 0.125 is 0.13, as on the
/// reference server (and not as the binary number falls: 1.005 is a little
/// less).
fn rounded(n: f64, decimals: usize, shift: i32) -> (String, bool) {
    let (mut digits, e) = digits_of(n);
    // Digits before the point.
    let mut whole = e + shift + 1;
    let kept = whole + decimals as i32;
    if kept < 0 {
        digits = Vec::new();
        whole = 0;
    } else {
        if whole < 0 {
            let mut padded = vec![0; (-whole) as usize];
            padded.append(&mut digits);
            digits = padded;
            whole = 0;
        }
        if keep_digits(&mut digits, (whole + decimals as i32) as usize) {
            whole += 1;
        }
    }
    digits.resize((whole.max(0) as usize) + decimals, 0);
    let shown = digits.iter().any(|d| *d != 0);
    let text: String = digits.iter().map(|d| (b'0' + d) as char).collect();
    let (before, after) = text.split_at(whole as usize);
    // (Nothing shifted to the left is still nothing.)
    let before = match before.trim_start_matches('0') {
        "" => "0",
        digits => digits,
    };
    match decimals {
        0 => (before.to_string(), shown),
        _ => (format!("{before}.{after}"), shown),
    }
}

/// A number as one digit, a point and so many decimals, and its power of ten.
fn rounded_mantissa(n: f64, decimals: usize) -> (String, i32) {
    let (mut digits, mut e) = digits_of(n);
    if keep_digits(&mut digits, decimals + 1) {
        e += 1;
        digits.truncate(decimals + 1);
    }
    let text: String = digits.iter().map(|d| (b'0' + d) as char).collect();
    match decimals {
        0 => (text, e),
        _ => (format!("{}.{}", &text[..1], &text[1..]), e),
    }
}

/// Appends a number with a fixed count of decimals as [`format_number`]
/// gives it for a plain format, worked out in whole numbers: the value
/// times the power of ten, rounded, its digits written with the point put
/// in. `false` (nothing appended) where that might not round as the exact
/// formatting does (the scaled value is near a half, too large, or not a
/// number): the caller formats it the exact way. A cellset's formatted
/// values are made of these, one per cell, and the standard formatting of
/// a float took 100 ns of each.
pub fn push_fixed(out: &mut Vec<u8>, n: f64, decimals: usize) -> bool {
    const POWERS: [f64; 7] = [1.0, 10.0, 100.0, 1_000.0, 10_000.0, 100_000.0, 1_000_000.0];
    if !n.is_finite() || decimals >= POWERS.len() {
        return false;
    }
    let scaled = n.abs() * POWERS[decimals];
    if scaled >= 1e15 {
        return false;
    }
    // The product is off by half a unit in its last place at most: where
    // that could carry it across a half, the exact formatting decides.
    let from_half = (scaled - scaled.floor() - 0.5).abs();
    if from_half <= scaled * 4e-16 + 1e-12 {
        return false;
    }
    let whole = scaled.round() as u64;
    if n < 0.0 && whole != 0 {
        out.push(b'-');
    }
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut rest = whole;
    let mut written = 0usize;
    loop {
        if written == decimals && decimals > 0 {
            at -= 1;
            digits[at] = b'.';
        }
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        written += 1;
        // (At least one digit before the point.)
        if rest == 0 && written > decimals {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
    true
}

#[cfg(test)]
mod tests {
    use super::format_number;

    /// The whole-number formatting gives what the exact formatting gives,
    /// wherever it answers at all, and answers nearly always.
    #[test]
    fn a_process_writes_dates() {
        assert_eq!(super::format_in_process(45000.75, "yyyy-mm-dd", ".", ","), "2023-03-15");
        assert_eq!(super::format_in_process(45000.75, "dd mmm", ".", ","), "15 Mar");
        assert_eq!(super::format_in_process(45000.75, "0.0", ",", "."), "45000,8");
    }

    #[test]
    fn fixed_decimals_match_the_exact_formatting() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed = crate::xorshift(seed);
            seed
        };
        let mut answered = 0usize;
        let mut cases: Vec<f64> = vec![
            0.0,
            -0.0,
            0.5,
            1.5,
            2.5,
            -0.5,
            0.005,
            0.015,
            1.005,
            2.675,
            1e14,
            9.99999e14,
            1e15,
            123456789.125,
            0.125,
            0.375,
            -0.004,
            -0.005,
            0.045,
            1.0,
            -1.0,
            99.995,
            999.9995,
            f64::NAN,
            f64::INFINITY,
            1e-9,
            -1e-9,
            4.35,
            8.345,
            1234567.891,
        ];
        for _ in 0..200_000 {
            let r = next();
            let whole = (r >> 40) as f64;
            cases.push(match r % 5 {
                0 => whole / 100.0,
                1 => (r >> 11) as f64 / (1u64 << 53) as f64 * 1e6 - 5e5,
                2 => whole / 8.0,
                3 => f64::from_bits(r) % 1e12,
                _ => whole / 1000.0 + 0.0005,
            });
        }
        for n in cases {
            for decimals in 0..=6 {
                let mut out = Vec::new();
                if super::push_fixed(&mut out, n, decimals) {
                    answered += 1;
                    assert_eq!(
                        String::from_utf8(out).unwrap(),
                        super::fixed_exact(n, decimals),
                        "{n:?} with {decimals} decimals"
                    );
                }
            }
        }
        assert!(answered > 1_000_000, "{answered}");
    }

    #[test]
    fn formats() {
        assert_eq!(format_number(10.0, "0.00"), "10.00");
        assert_eq!(format_number(1234567.891, "0.00"), "1234567.89");
        assert_eq!(format_number(-6.0, "0.00"), "-6.00");
        assert_eq!(format_number(5.5, "0.0"), "5.5");
        assert_eq!(format_number(1234567.891, "#,##0.00"), "1,234,567.89");
        assert_eq!(format_number(0.256, "0.0%"), "25.6%");
        assert_eq!(format_number(0.0, "0.00"), "0.00");
        assert_eq!(format_number(-0.001, "0.00"), "0.00");
    }

    /// What the reference server shows of each in a query.
    #[test]
    fn formats_of_a_query() {
        let numbers = [1234.567, -1234.567, 0.0, 0.256, -0.004, 1234567.0, 5.0];
        for (format, expect) in [
            ("#.#", ["1234.6", "-1234.6", "0", "0.3", "0", "1234567", "5"]),
            ("0.0#", ["1234.57", "-1234.57", "0.0", "0.26", "0.0", "1234567.0", "5.0"]),
            ("000", ["1235", "-1235", "000", "000", "000", "1234567", "005"]),
            ("000.00", ["1234.57", "-1234.57", "000.00", "000.26", "000.00", "1234567.00", "005.00"]),
            ("#.#%", ["123456.7%", "-123456.7%", "0%", "25.6%", "-0.4%", "123456700%", "500%"]),
            ("0%", ["123457%", "-123457%", "0%", "26%", "0%", "123456700%", "500%"]),
            ("$#,##0.00", ["$1,234.57", "-$1,234.57", "$0.00", "$0.26", "$0.00", "$1,234,567.00", "$5.00"]),
            ("#,##0.00;(#,##0.00)", ["1,234.57", "(1,234.57)", "0.00", "0.26", "0.00", "1,234,567.00", "5.00"]),
            ("#,##0.00;(#,##0.00);-", ["1,234.57", "(1,234.57)", "-", "0.26", "0.00", "1,234,567.00", "5.00"]),
            ("#,##0,", ["1", "-1", "0", "0", "0", "1,235", "0"]),
            ("0.00E+00", ["1.23E+03", "-1.23E+03", "0.00E+00", "2.56E-01", "-4.00E-03", "1.23E+06", "5.00E+00"]),
            ("0.0E-0", ["1.2E3", "-1.2E3", "0.0E0", "2.6E-1", "-4.0E-3", "1.2E6", "5.0E0"]),
            ("0 \"units\"", ["1235 units", "-1235 units", "0 units", "0 units", "0 units", "1234567 units", "5 units"]),
            ("\\x0", ["x1235", "-x1235", "x0", "x0", "x0", "x1234567", "x5"]),
            ("(0)", ["(1235)", "-(1235)", "(0)", "(0)", "(0)", "(1234567)", "(5)"]),
            ("0.0;0.00;\"nil\"", ["1234.6", "1234.6", "nil", "0.3", "0.0", "1234567.0", "5.0"]),
            ("0000,000", ["0,001,235", "-0,001,235", "0,000,000", "0,000,000", "0,000,000", "1,234,567", "0,000,005"]),
            ("%0", ["%123457", "-%123457", "%0", "%26", "%0", "%123456700", "%500"]),
            ("0.", ["1235.", "-1235.", "0.", "0.", "0.", "1234567.", "5."]),
            (".00", ["1234.57", "-1234.57", ".00", ".26", ".00", "1234567.00", "5.00"]),
            ("00.0%", ["123456.7%", "-123456.7%", "00.0%", "25.6%", "-00.4%", "123456700.0%", "500.0%"]),
        ] {
            assert_eq!(numbers.map(|n| format_number(n, format)), expect, "{format}");
        }
        assert_eq!(format_number(-1234.567, "0;;"), "");
        assert_eq!(format_number(0.0, ".##"), ".0");
        assert_eq!(format_number(f64::INFINITY, "0.00"), "#N/A");
        assert_eq!(format_number(f64::NAN, "#,##0"), "#N/A");
    }

    /// And in a process.
    #[test]
    fn formats_of_a_process() {
        let numbers = [1234.567, -1234.567, 0.0, 0.256, 5.0];
        for (format, expect) in [
            ("#", ["1235", "-1235", "", "", "5"]),
            ("#.##", ["1234.57", "-1234.57", "", ".26", "5"]),
            ("0.##", ["1234.57", "-1234.57", "0", "0.26", "5"]),
            ("#,###", ["1,235", "-1,235", "", "", "5"]),
            ("000.00", ["1234.57", "-1234.57", "000.00", "000.26", "005.00"]),
            ("0.0%", ["123456.7%", "-123456.7%", "0.0%", "25.6%", "500.0%"]),
            ("#,##0.00;(#,##0.00)", ["1,234.57", "(1,234.57)", "0.00", "0.26", "5.00"]),
            ("#,##0.00_);(#,##0.00)", ["1,234.57", "(1,234.57)", "0.00", "0.26", "5.00"]),
            ("0.0;0.00;\"nil\"", ["1234.6", "1234.57", "nil", "0.3", "5.0"]),
            ("0.00E+00", ["1.23E+03", "-1.23E+03", "0.00E+00", "2.56E-01", "5.00E+00"]),
            ("0\"x\"", ["1235x", "-1235x", "0x", "0x", "5x"]),
            (".00", ["1234.57", "-1234.57", ".00", ".26", "5.00"]),
        ] {
            assert_eq!(numbers.map(|n| super::format_in_process(n, format, ".", ",")), expect, "{format}");
        }
        assert_eq!(super::format_in_process(1234567.891, "#,##0.00", ",", "."), "1.234.567,89");
        assert_eq!(super::format_in_process(1234567.891, "#,##0.00", "", ""), "123456789");
    }
}
