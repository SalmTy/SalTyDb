//! Pure scalar functions shared by rules and processes (string and numeric
//! functions that read nothing but their arguments).

/// A numeric or string value.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    Num(f64),
    Str(String),
}

impl Scalar {
    pub fn num(&self) -> f64 {
        match self {
            Scalar::Num(n) => *n,
            Scalar::Str(s) => s.trim().parse().unwrap_or(0.0),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Scalar::Num(n) => number_text(*n),
            Scalar::Str(s) => s.clone(),
        }
    }
}

/// A number as text, wherever one is turned into text: by a rule, by a
/// process (`NumberToString`), for an attribute or a cell read as a string.
/// Up to 15 significant digits and no exponent, as the reference server
/// writes numbers (`0.1 + 0.2` is `0.3`). There was a second way, for rules
/// and attributes, that wrote every digit of the binary number: the same
/// number then read differently in a rule and in a process.
pub fn number_text(n: f64) -> String {
    if n == 0.0 {
        return "0".into();
    }
    // Whole numbers of up to 15 digits (counters, keys built from numbers):
    // their digits as they are.
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return (n as i64).to_string();
    }
    // The shortest digits that read back as the number: when there are 15
    // or fewer, they are its 15-digit rounding (consecutive 15-digit numbers
    // lie further apart than the number's precision), with no formatting
    // into an exponent and back. Most numbers in a model are such. (Not
    // for subnormal numbers, which hold fewer digits than that.)
    if n.is_normal() {
        let mut buf = ryu::Buffer::new();
        let shortest = buf.format_finite(n);
        let (mantissa, exp) = shortest.split_once('e').unwrap_or((shortest, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        let negative = mantissa.starts_with('-');
        let mantissa = mantissa.trim_start_matches('-');
        let (whole, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let frac = frac.trim_end_matches('0');
        let all = format!("{whole}{frac}");
        let leading = all.len() - all.trim_start_matches('0').len();
        let digits = all[leading..].trim_end_matches('0');
        if !digits.is_empty() && digits.len() <= 15 {
            let point = whole.len() as i32 - leading as i32 + exp;
            return layout(negative, digits, point);
        }
    }
    let sci = format!("{n:.14e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    layout(negative, digits, exp + 1)
}

/// Significant `digits` with `point` of them before the decimal point
/// (none or fewer: zeros after it first), written without an exponent.
fn layout(negative: bool, digits: &str, point: i32) -> String {
    let mut out = String::with_capacity(digits.len() + point.unsigned_abs() as usize + 3);
    if negative {
        out.push('-');
    }
    if point <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-point) as usize));
        out.push_str(digits);
    } else if point as usize >= digits.len() {
        out.push_str(digits);
        out.extend(std::iter::repeat_n('0', point as usize - digits.len()));
    } else {
        out.push_str(&digits[..point as usize]);
        out.push('.');
        out.push_str(&digits[point as usize..]);
    }
    out
}

/// Result type of a pure function: `Str` or `Num`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Returns {
    Num,
    Str,
}

/// Argument and result types of a pure function (uppercase name), or
/// `None` when `name` is not one.
pub fn signature(name: &str) -> Option<(&'static [Returns], Returns)> {
    use Returns::{Num as N, Str as S};
    Some(match name {
        "ABS" | "ROUND" | "INT" | "SQRT" | "LN" | "EXP" | "LOG" | "SIGN" | "ISUND" => (&[N], N),
        "ROUNDP" | "MOD" | "MIN" | "MAX" => (&[N, N], N),
        "UNDEF" => (&[], N),
        "STR" => (&[N, N, N], S),
        "NUMBR" | "LONG" => (&[S], N),
        "SUBST" | "DELET" => (&[S, N, N], S),
        "SCAN" => (&[S, S], N),
        "TRIM" | "UPPER" | "LOWER" | "CAPIT" => (&[S], S),
        "CHAR" => (&[N], S),
        "CODE" => (&[S, N], N),
        "FILL" => (&[S, N], S),
        "INSRT" => (&[S, S, N], S),
        "DAYNO" | "DAY" | "MONTH" | "YEAR" => (&[S], N),
        "DATE" => (&[N, N], S),
        "DATES" => (&[N, N, N], S),
        "TIMST" => (&[N, S, N], S),
        "SIN" | "COS" | "TAN" | "ASIN" | "ACOS" | "ATAN" => (&[N], N),
        "FV" | "PV" | "PAYMT" => (&[N, N, N], N),
        "CODEW" => (&[S, N], N),
        "CHARW" => (&[N], S),
        "TIMVL" => (&[N, S, N], N),
        "NOW" => (&[], N),
        "TODAY" => (&[N], S),
        "TIME" => (&[], S),
        _ => return None,
    })
}

/// The most characters a function makes from a count it is given (FILL's
/// length, STR's width): a count is a number in a rule or a process, and
/// 1e15 of them is memory the server does not have.
const MAX_MADE: usize = 1 << 20;

/// The widest STR pads to (the widest the formatter pads to at all: a wider
/// one is a panic, which ends the server).
const MAX_WIDTH: usize = u16::MAX as usize;

/// The most decimals a number is written with (STR, a format of zeros): a
/// double has no digit past the 1074th, and the formatter panics past 65535.
pub(crate) const MAX_DECIMALS: usize = 1100;

/// Rounds to the nearest integer, halves up (toward +infinity).
fn round_half_up(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// The reference server STR: `dec` decimals with halves rounded away from
/// zero on the binary value (0.125 -> "0.13", 1.005 -> "1.00"), the sign
/// of a negative number that rounds to zero kept ("-0"), right-aligned in
/// `len` characters (wider when it does not fit).
fn str_fixed(n: f64, len: usize, dec: usize) -> String {
    // (A number that is no number, EXP(1000) say, is written as 0, as an
    // undefined value reads: there are no digits to round.)
    let n = if n.is_finite() { n } else { 0.0 };
    // Rounded from the number's exact binary value, halves away from zero,
    // as the reference server does: 25.15 (25.1499...) gives 25.1, 2.25
    // (exact) 2.3. (Scaling first rounded 25.15 * 10 to 251.5: 25.2.)
    const EXTRA: usize = 40;
    let long = format!("{:.*}", dec + EXTRA, n.abs());
    let (head, tail) = long.split_at(long.len() - EXTRA);
    let mut digits: Vec<u8> = head.trim_end_matches('.').bytes().collect();
    if tail.as_bytes().first().is_some_and(|d| *d >= b'5') {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, b'1');
                break;
            }
            i -= 1;
            match digits[i] {
                b'.' => continue,
                b'9' => digits[i] = b'0',
                d => {
                    digits[i] = d + 1;
                    break;
                }
            }
        }
    }
    let body = String::from_utf8(digits).unwrap_or_default();
    // (Of no width asked for, no 0 before the point.)
    let body = match len {
        0 if body.len() > 1 => body.strip_prefix('0').map_or(body.clone(), String::from),
        _ => body,
    };
    let text = if n < 0.0 { format!("-{body}") } else { body };
    format!("{text:>len$}")
}

/// The reference server NUMBR: characters that cannot be part of a number
/// are dropped ('Q4' -> 4, '$5' -> 5, '1 2' -> 12, '1,2' -> 12, '5%' -> 5,
/// 'abc' -> 0), parentheses negate ('(5)' -> -5), and what is left must be
/// one number ('3 -8', '1.2.3', '1e', '-' are error cells: NaN). `0x` begins a hexadecimal number.
pub fn numbr(s: &str) -> f64 {
    if let Some(hex) = s.trim().strip_prefix("0x").or_else(|| s.trim().strip_prefix("0X")) {
        if let Ok(n) = u64::from_str_radix(hex, 16) {
            return n as f64;
        }
    }
    let kept: String =
        s.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E' | '(' | ')')).collect();
    let (kept, negative) = match kept.strip_prefix('(').and_then(|k| k.strip_suffix(')')) {
        Some(inner) => (inner.to_string(), true),
        None => (kept, false),
    };
    if kept.is_empty() {
        return 0.0;
    }
    if kept.chars().all(|c| matches!(c, 'e' | 'E')) {
        return 0.0;
    }
    match kept.parse::<f64>() {
        Ok(v) if v.is_finite() => {
            if negative {
                -v
            } else {
                v
            }
        }
        _ => f64::NAN,
    }
}

/// Evaluates a pure function (uppercase name) on evaluated arguments, or
/// `None` when `name` is not one. Missing arguments read as 0 / empty.
/// A function of at most two numbers that gives a number (an argument not
/// given is 0).
pub type NumFn = fn(f64, f64) -> f64;

/// The function of a name that takes at most two numbers and gives a
/// number, as a function to call: found once, by whoever compiles a call
/// (a rule's kernel called it by its name for every cell).
pub fn numeric(name: &str) -> Option<NumFn> {
    Some(match name {
        "ABS" => |a, _| a.abs(),
        // As the reference server: halves round up (-7.5 -> -7, 2.5 -> 3),
        // and ROUNDP works on the decimal value (2.345 -> 2.35, 1.005 -> 1.01).
        // So does ROUND: a half the product of two numbers came a hair
        // under is a half (0.282 * 1.0125 * 100000 is 28552.499999999996,
        // and rounds to 28553; it was 28552, and a rate rolled forward from
        // it a hundred-thousandth off for the rest of its months).
        "ROUND" => |a, _| round_half_up(a + a.abs() * 1e-12),
        "ROUNDP" => |a, b| {
            let p = 10f64.powi(b as i32);
            let scaled = a * p;
            round_half_up(scaled + scaled.abs() * 1e-12) / p
        },
        // The largest integer not above the value (-7.5 -> -8).
        "INT" => |a, _| a.floor(),
        // MOD(a, 0) is an error cell (NaN) when a is non-zero, as on the
        // reference server; 0 when a is (a cell its feeders would not reach).
        "MOD" => |a, b| if b == 0.0 && a == 0.0 { 0.0 } else { a % b },
        "SQRT" => |a, _| a.sqrt(),
        "LN" => |a, _| a.ln(),
        "EXP" => |a, _| a.exp(),
        "LOG" => |a, _| a.log10(),
        // (An undefined number is the answer only in front, as on the
        // reference server: the second number where it compares.)
        "MIN" => |a, b| if b < a { b } else { a },
        "MAX" => |a, b| if b > a { b } else { a },
        "SIGN" => |a, _| {
            if a > 0.0 {
                1.0
            } else if a < 0.0 {
                -1.0
            } else {
                0.0
            }
        },
        "ISUND" => |a, _| f64::from(u8::from(!a.is_finite())),
        // (Nothing, in a rule: an error cell, as on the reference server,
        // would make every total over it one where no feeder keeps the
        // empty cells out of them.)
        "UNDEF" => |_, _| 0.0,
        // Radians.
        "SIN" => |a, _| a.sin(),
        "COS" => |a, _| a.cos(),
        "TAN" => |a, _| a.tan(),
        "ASIN" => |a, _| a.asin(),
        "ACOS" => |a, _| a.acos(),
        "ATAN" => |a, _| a.atan(),
        _ => return None,
    })
}

pub fn call(name: &str, args: &[Scalar]) -> Option<Scalar> {
    let num = |i: usize| args.get(i).map_or(0.0, Scalar::num);
    let text = |i: usize| args.get(i).map(Scalar::text).unwrap_or_default();
    let pos = |i: usize| (num(i) as usize).max(1) - 1;
    if let Some(f) = numeric(name) {
        return Some(Scalar::Num(f(num(0), num(1))));
    }
    Some(match name {
        "STR" => {
            let (n, len, dec) = (num(0), (num(1) as usize).min(MAX_WIDTH), (num(2) as usize).min(MAX_DECIMALS));
            Scalar::Str(str_fixed(n, len, dec))
        }
        "NUMBR" => Scalar::Num(numbr(&text(0))),
        // (A place before the text is an error, as on the reference server;
        // one past its end is no text.)
        "SUBST" if num(1) < 1.0 => Scalar::Str(OUTSIDE.into()),
        "SUBST" => {
            let s: Vec<char> = text(0).chars().collect();
            Scalar::Str(s.iter().skip(pos(1)).take(num(2) as usize).collect())
        }
        "SCAN" => {
            let (sub, s) = (text(0), text(1));
            Scalar::Num(s.find(&sub).map_or(0.0, |b| (s[..b].chars().count() + 1) as f64))
        }
        "LONG" => Scalar::Num(text(0).chars().count() as f64),
        "TRIM" => Scalar::Str(text(0).trim().to_string()),
        "UPPER" => Scalar::Str(text(0).chars().map(upper).collect()),
        "LOWER" => Scalar::Str(text(0).to_lowercase()),
        "CAPIT" => Scalar::Str(
            text(0)
                .split(' ')
                .map(|w| {
                    let mut c = w.chars();
                    match c.next() {
                        Some(f) => upper(f).to_string() + &c.as_str().to_lowercase(),
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
        // (Of 256 codes: `CHARW` takes the others.)
        "CHAR" => Scalar::Str(character(num(0).trunc().max(0.0) % 256.0)),
        "CODE" if num(1) < 1.0 => Scalar::Num(0.0),
        "CODE" => {
            let s: Vec<char> = text(0).chars().collect();
            Scalar::Num(s.get(pos(1)).map_or(0.0, |c| *c as u32 as f64))
        }
        "FILL" => Scalar::Str(text(0).chars().cycle().take((num(1) as usize).min(MAX_MADE)).collect()),
        "DELET" => {
            let s: Vec<char> = text(0).chars().collect();
            let (start, n) = (pos(1), num(2) as usize);
            if num(1) < 1.0 || start >= s.len() || num(2) < 0.0 {
                return Some(Scalar::Str(OUTSIDE.into()));
            }
            Scalar::Str(
                s.iter()
                    .enumerate()
                    .filter(|(i, _)| *i < start || *i >= start.saturating_add(n))
                    .map(|(_, c)| *c)
                    .collect(),
            )
        }
        "INSRT" => {
            let (sub, s) = (text(0), text(1));
            let p = pos(2);
            if num(2) < 1.0 || p > s.chars().count() {
                return Some(Scalar::Str(OUTSIDE.into()));
            }
            let mut out: String = s.chars().take(p).collect();
            out.push_str(&sub);
            out.extend(s.chars().skip(p));
            Scalar::Str(out)
        }
        // Dates: serial numbers (days since 1960-01-01) and `yy-mm-dd` /
        // `yyyy-mm-dd` strings.
        "DAYNO" => Scalar::Num(day_number(&text(0))),
        "DATE" => Scalar::Str(date_string(num(0).floor(), num(1) != 0.0)),
        "DATES" => Scalar::Str(dates(num(0) as i64, num(1) as i64, num(2) as i64)),
        "TIMST" => Scalar::Str(timst(windowed(num(0), num(2)), &text(1))),
        // Annuities: FV and PV of a payment per period, PAYMT of a
        // principal, at a rate per period over a number of periods.
        "FV" | "PV" | "PAYMT" => Scalar::Num(annuity(name, num(0), num(1), num(2))),
        // Characters are Unicode already: the wide forms are the plain ones.
        "CODEW" => {
            let s: Vec<char> = text(0).chars().collect();
            Scalar::Num(s.get(pos(1)).map_or(0.0, |c| *c as u32 as f64))
        }
        "CHARW" => Scalar::Str(character(num(0))),
        "TIMVL" => Scalar::Num(timvl(windowed(num(0), num(2)), &text(1))),
        // The clock (UTC): serial date and time, `yy-mm-dd` (`yyyy-mm-dd`
        // with a non-zero argument), `hh:mm`.
        "NOW" => Scalar::Num(serial_now()),
        "TODAY" => Scalar::Str(date_string(serial_now().floor(), num(0) != 0.0)),
        "TIME" => {
            let minutes = (serial_now().fract() * 1440.0).floor() as u32;
            Scalar::Str(format!("{:02}:{:02}", minutes / 60, minutes % 60))
        }
        "DAY" | "MONTH" | "YEAR" => {
            let parts: Vec<f64> = text(0).split(['-', '/']).map(|p| p.trim().parse().unwrap_or(0.0)).collect();
            let i = match name {
                "YEAR" => 0,
                "MONTH" => 1,
                _ => 2,
            };
            Scalar::Num(parts.get(i).copied().unwrap_or(0.0))
        }
        _ => return None,
    })
}

// Serial dates: days since 1960-01-01, the fraction the time of day.

/// Now as a serial date and time.
pub fn serial_now() -> f64 {
    // 1960-01-01 is 3653 days before the Unix epoch.
    crate::time::now_ms() as f64 / 86_400_000.0 + SERIAL_EPOCH as f64
}

/// `FV`, `PV` and `PAYMT`. At a rate of 0 the formulas divide 0 by 0:
/// an error cell, as on the reference server (not the plain product).
fn annuity(name: &str, amount: f64, rate: f64, periods: f64) -> f64 {
    let growth = (1.0 + rate).powf(periods);
    match name {
        "FV" => amount * (growth - 1.0) / rate,
        "PV" => amount * (1.0 - 1.0 / growth) / rate,
        _ => amount * rate / (1.0 - 1.0 / growth),
    }
}

/// `TIMVL`: a part of a serial date and time: `Y` the year, `M` the
/// month, `D` the day, `H` the hour, `I` the minute, `S` the second.
/// A serial date as dates are written of it: of the hundred years from 1960
/// (36,525 days), unless the years past them are asked for.
pub fn windowed(serial: f64, extended: f64) -> f64 {
    const DAYS: f64 = 36_525.0;
    match extended != 0.0 || (0.0..DAYS).contains(&serial) || !serial.is_finite() {
        true => serial,
        false => serial.rem_euclid(DAYS),
    }
}

pub fn timvl(serial: f64, part: &str) -> f64 {
    let (y, m, d) = civil(serial.floor() as i64);
    let seconds = (serial.fract() * 86_400.0 + 1e-6).floor() as i64;
    match part.trim().to_ascii_uppercase().as_str() {
        "Y" => y as f64,
        "M" => f64::from(m),
        "D" => f64::from(d),
        "H" => (seconds / 3600) as f64,
        "I" => (seconds / 60 % 60) as f64,
        "S" => (seconds % 60) as f64,
        _ => f64::NAN,
    }
}

/// The order of two texts for the `@` comparisons of rules and processes
/// (`@=`, `@<>`, `@<`, ...): as the reference server compares them,
/// without regard to case and with spaces left out (`'a b' @= 'AB'`), the
/// way it matches names. Builds no strings.
pub fn text_order(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .filter(|c| !c.is_ascii_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .cmp(b.bytes().filter(|c| !c.is_ascii_whitespace()).map(|c| c.to_ascii_lowercase()));
    }
    a.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .cmp(b.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase))
}

/// Days from 1960-01-01, where serial dates begin, to 1970-01-01.
const SERIAL_EPOCH: i64 = 3653;

/// The (year, month, day) of a serial date (days since 1960-01-01).
pub fn civil(days_since_1960: i64) -> (i64, u32, u32) {
    crate::time::civil_from_days(days_since_1960.saturating_sub(SERIAL_EPOCH))
}

pub fn date_string(serial: f64, four_digit_year: bool) -> String {
    let (y, m, d) = civil(serial as i64);
    if four_digit_year {
        format!("{y:04}-{m:02}-{d:02}")
    } else {
        format!("{:02}-{m:02}-{d:02}", y.rem_euclid(100))
    }
}

/// What a text function gives for a place outside its text.
const OUTSIDE: &str = "*ERR*";

/// A character as an upper case one, where that is one character (`ß` has
/// none: it stays).
pub(crate) fn upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// The character of a code (code 0 has none).
fn character(code: f64) -> String {
    char::from_u32(code as u32).filter(|c| *c != '\0').map(String::from).unwrap_or_default()
}

/// `DAYNO`: days before 1960 have no number.
pub fn day_number(s: &str) -> f64 {
    match dayno(s) {
        n if n < 0.0 => f64::NAN,
        n => n,
    }
}

pub fn dayno(s: &str) -> f64 {
    // Text that is not three numbers, or a month past 12, is an error cell
    // (NaN), as on the reference server; a day past the end of its month is
    // the month's last (2024-02-30 is 2024-02-29).
    let parts: Option<Vec<i64>> = s.split(['-', '/']).map(|p| p.trim().parse().ok()).collect();
    let Some([y, m, d]) = parts.as_deref().and_then(|p| <[i64; 3]>::try_from(p).ok()) else { return f64::NAN };
    if !(1..=12).contains(&m) {
        return f64::NAN;
    }
    let y = if y < 100 {
        if y < 60 {
            2000 + y
        } else {
            1900 + y
        }
    } else {
        y
    };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(m - 1) as usize];
    let d = d.min(last);
    (crate::time::days_from_civil(y, m as u32, d as u32) + SERIAL_EPOCH) as f64
}

pub fn timst(serial: f64, format: &str) -> String {
    let (y, m, d) = civil(serial.floor() as i64);
    // (The seconds gone by, as on the reference server and in TIMVL: rounded,
    // the last second of a day was 24:00:00.)
    let secs = ((serial - serial.floor()) * 86_400.0).floor() as i64;
    let (hh, mm, ss) = (secs / 3600, secs / 60 % 60, secs % 60);
    let months = crate::time::MONTHS;
    let mut out = String::new();
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('y') => out.push_str(&format!("{:02}", y.rem_euclid(100))),
            Some('Y') => out.push_str(&format!("{y:04}")),
            Some('m') => out.push_str(&format!("{m:02}")),
            Some('M') => out.push_str(&months[(m - 1) as usize].to_uppercase()),
            Some('d') => out.push_str(&format!("{d:02}")),
            Some('D') => out.push_str(&d.to_string()),
            Some('h') => out.push_str(&format!("{hh:02}")),
            Some('H') => out.push_str(&(if hh % 12 == 0 { 12 } else { hh % 12 }).to_string()),
            Some('i') => out.push_str(&format!("{mm:02}")),
            Some('s') => out.push_str(&format!("{ss:02}")),
            Some('p') => out.push_str(if hh < 12 { "a.m." } else { "p.m." }),
            Some('P') => out.push_str(if hh < 12 { "A.M." } else { "P.M." }),
            // (Codes there are none of give nothing.)
            Some(_) => {}
            None => out.push('\\'),
        }
    }
    out
}

/// DATES: a date of its year, month and day, `yy-mm-dd` (`yyyy-mm-dd` for a
/// year of four digits).
fn dates(y: i64, m: i64, d: i64) -> String {
    if y >= 100 {
        format!("{y:04}-{m:02}-{d:02}")
    } else {
        format!("{y:02}-{m:02}-{d:02}")
    }
}

#[cfg(test)]
mod tests {
    /// ROUND takes a number for its decimal value, as ROUNDP does: a half
    /// that multiplying left a hair under is rounded up.
    #[test]
    fn round_takes_a_half_a_hair_under_for_a_half() {
        let round = super::numeric("ROUND").unwrap();
        for (base, by, rounded) in [(0.282, 1.0125, 28553.0), (0.218, 1.0125, 22073.0), (0.174, 1.0125, 17618.0)] {
            let x: f64 = base * by * 100000.0;
            assert!(x.fract() < 0.5, "{x} is under the half");
            assert_eq!(round(x, 0.0), rounded);
        }
        assert_eq!(round(2.5, 0.0), 3.0);
        assert_eq!(round(-7.5, 0.0), -7.0);
        assert_eq!(round(2.4999, 0.0), 2.0);
        assert_eq!(round(-2.5001, 0.0), -3.0);
        assert_eq!(round(0.0, 0.0), 0.0);
    }

    /// The shortest-digits path gives what rounding to 15 digits through an
    /// exponent gives, for numbers of every size and precision.
    #[test]
    fn number_text_matches_the_15_digit_rounding() {
        fn reference(n: f64) -> String {
            let sci = format!("{n:.14e}");
            let (mantissa, exp) = sci.split_once('e').unwrap();
            let exp: i32 = exp.parse().unwrap();
            let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
            let digits = digits.trim_end_matches('0');
            super::layout(mantissa.starts_with('-'), if digits.is_empty() { "0" } else { digits }, exp + 1)
        }
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            x = crate::xorshift(x);
            x
        };
        for i in 0..400_000 {
            let r = next();
            let n = match i % 4 {
                // Any bit pattern.
                0 => f64::from_bits(r),
                // Decimals of a few digits, as entered.
                1 => (r % 10_000_000) as f64 / 10f64.powi((r >> 40) as i32 % 9),
                // Ratios and sums.
                2 => (r % 1000) as f64 / ((r >> 20) % 997 + 1) as f64,
                _ => (r % 100_000) as f64 * 0.01 + 0.1 * ((r >> 30) % 7) as f64,
            };
            if !n.is_finite() || n == 0.0 || (n.fract() == 0.0 && n.abs() < 1e15) {
                continue;
            }
            assert_eq!(number_text(n), reference(n), "{n:e} ({:#x})", n.to_bits());
        }
        assert_eq!(number_text(0.1 + 0.2), "0.3");
        assert_eq!(number_text(1e-7), "0.0000001");
        assert_eq!(number_text(-1234.5), "-1234.5");
        assert_eq!(number_text(1.5e20), "150000000000000000000");
    }

    use super::*;

    #[test]
    fn string_functions() {
        let s = |x: &str| Scalar::Str(x.into());
        let n = Scalar::Num;
        assert_eq!(call("SUBST", &[s("abcdef"), n(2.0), n(3.0)]), Some(s("bcd")));
        assert_eq!(call("SCAN", &[s("cd"), s("abcdef")]), Some(n(3.0)));
        assert_eq!(call("INSRT", &[s("X"), s("abc"), n(2.0)]), Some(s("aXbc")));
        assert_eq!(call("DELET", &[s("abcdef"), n(2.0), n(2.0)]), Some(s("adef")));
        assert_eq!(call("NUMBR", &[s("Q4")]), Some(n(4.0)));
        assert_eq!(call("NOPE", &[]), None);
        assert_eq!(signature("SUBST").unwrap().1, Returns::Str);
    }

    /// Every pure function, given extreme arguments of the types it takes
    /// (huge, tiny, negative, NaN, infinite numbers; empty, long and
    /// non-ASCII text), answers without a panic and makes no text longer
    /// than the most a function makes: one rule or process value must not
    /// end the server (architecture A2).
    #[test]
    fn extreme_arguments_neither_panic_nor_flood() {
        const NAMES: &[&str] = &[
            "ABS", "ROUND", "INT", "SQRT", "LN", "EXP", "LOG", "SIGN", "ISUND", "ROUNDP", "MOD", "MIN", "MAX", "UNDEF",
            "STR", "NUMBR", "LONG", "SUBST", "DELET", "SCAN", "TRIM", "UPPER", "LOWER", "CAPIT", "CHAR", "CODE",
            "FILL", "INSRT", "DAYNO", "DAY", "MONTH", "YEAR", "DATE", "DATES", "TIMST", "SIN", "COS", "TAN", "ASIN",
            "ACOS", "ATAN", "FV", "PV", "PAYMT", "CODEW", "CHARW", "TIMVL", "TODAY",
        ];
        let numbers = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            1e-300,
            -1e-300,
            1e15,
            -1e15,
            1e300,
            -1e300,
            f64::MAX,
            f64::MIN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            4_294_967_296.5,
            65_536.0,
            1_114_112.0,
        ];
        let texts = [String::new(), "abc".into(), "é漢😀".into(), "x".repeat(70_000), "2024-02-30".into(), "%d".into()];
        for name in NAMES {
            let (params, _) = signature(name).unwrap_or_else(|| panic!("{name} has no signature"));
            // Each parameter in turn takes each extreme value, the others an ordinary one.
            for at in 0..params.len().max(1) {
                let choices = match params.get(at) {
                    Some(Returns::Num) => numbers.iter().map(|n| Scalar::Num(*n)).collect::<Vec<_>>(),
                    Some(Returns::Str) => texts.iter().map(|t| Scalar::Str(t.clone())).collect(),
                    None => vec![Scalar::Num(0.0)],
                };
                for choice in choices {
                    let args: Vec<Scalar> = params
                        .iter()
                        .enumerate()
                        .map(|(i, p)| match (i == at, p) {
                            (true, _) => choice.clone(),
                            (false, Returns::Num) => Scalar::Num(2.0),
                            (false, Returns::Str) => Scalar::Str("abc".into()),
                        })
                        .collect();
                    let r = std::panic::catch_unwind(|| call(name, &args));
                    let shown: Vec<String> = args.iter().map(|a| format!("{a:?}").chars().take(40).collect()).collect();
                    match r {
                        Err(_) => panic!("{name}({shown:?}) panicked"),
                        Ok(Some(Scalar::Str(t))) => {
                            assert!(
                                t.len() <= MAX_MADE.max(70_000 * 2 + 64),
                                "{name}({shown:?}) made {} bytes",
                                t.len()
                            )
                        }
                        Ok(_) => {}
                    }
                }
            }
        }
    }

    /// A count no memory holds makes the most the function makes, not a
    /// failed allocation (which ends the server).
    #[test]
    fn counts_are_bounded() {
        let s = |x: &str| Scalar::Str(x.into());
        let n = Scalar::Num;
        let len = |v: Option<Scalar>| match v {
            Some(Scalar::Str(t)) => t.len(),
            other => panic!("{other:?}"),
        };
        assert_eq!(len(call("FILL", &[s("ab"), n(1e15)])), MAX_MADE);
        assert_eq!(len(call("STR", &[n(1.5), n(1e15), n(2.0)])), MAX_WIDTH);
        assert_eq!(len(call("STR", &[n(1.5), n(70_000.0), n(2.0)])), MAX_WIDTH);
        assert_eq!(len(call("STR", &[n(1.5), n(1.0), n(1e15)])), MAX_DECIMALS + 2);
        assert_eq!(call("DELET", &[s("abcdef"), n(2.0), n(1e30)]), Some(s("a")));
        assert_eq!(call("SUBST", &[s("abcdef"), n(2.0), n(1e30)]), Some(s("bcdef")));
        assert_eq!(call("SUBST", &[s("abcdef"), n(1e30), n(1e30)]), Some(s("")));
    }

    /// STR as the reference server rounds (checked there): the exact binary
    /// value, halves away from zero.
    #[test]
    fn str_rounds_the_exact_value() {
        for (x, one, two) in [
            (25.15, "25.1", "25.15"),
            (0.2515 * 100.0, "25.1", "25.15"),
            (-25.15, "-25.1", "-25.15"),
            (17.45, "17.4", "17.45"),
            (2.25, "2.3", "2.25"),
            (2.35, "2.4", "2.35"),
            (2.45, "2.5", "2.45"),
            (0.125, "0.1", "0.13"),
            (1.005, "1.0", "1.00"),
            (14.55, "14.6", "14.55"),
            (57.15, "57.1", "57.15"),
            (0.15, "0.1", "0.15"),
            (9.96, "10.0", "9.96"),
        ] {
            assert_eq!(str_fixed(x, 8, 1), format!("{one:>8}"), "{x}");
            assert_eq!(str_fixed(x, 8, 2), format!("{two:>8}"), "{x}");
        }
        assert_eq!(str_fixed(99.5, 0, 0), "100");
        assert_eq!(str_fixed(7.0, 3, 0), "  7");
    }

    #[test]
    fn date_functions() {
        let s = |x: &str| Scalar::Str(x.into());
        let n = Scalar::Num;
        assert_eq!(call("DAYNO", &[s("98-03-26")]), Some(n(13964.0)));
        assert_eq!(call("DAYNO", &[s("2026-11-08")]), call("DAYNO", &[s("26-11-08")]));
        // (As on the reference server: not a date is an error cell, a day past
        // the month is its last.)
        for bad in ["", "abcd", "ollo-w-01", "2024-13-01"] {
            assert!(matches!(call("DAYNO", &[s(bad)]), Some(Scalar::Num(x)) if x.is_nan()), "{bad}");
        }
        assert_eq!(call("DAYNO", &[s("2024-02-30")]), call("DAYNO", &[s("2024-02-29")]));
        assert_eq!(call("DAYNO", &[s("2024-1-5")]), Some(n(23380.0)));
        assert_eq!(call("DATE", &[n(13964.0)]), Some(s("98-03-26")));
        assert_eq!(call("DATE", &[n(13964.0), n(1.0)]), Some(s("1998-03-26")));
        assert_eq!(call("DATES", &[n(2024.0), n(2.0), n(29.0)]), Some(s("2024-02-29")));
        assert_eq!(call("MONTH", &[s("2024-02-29")]), Some(n(2.0)));
        assert_eq!(call("TIMST", &[n(13964.5), s("\\Y-\\m-\\d \\h:\\i")]), Some(s("1998-03-26 12:00")));
    }
}
