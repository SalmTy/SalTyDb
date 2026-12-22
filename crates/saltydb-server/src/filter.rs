//! OData `$filter` expressions (the subset the reference server supports).
//!
//! * Logical: `and`, `or`, `not`, parentheses
//! * Comparison: `eq`, `ne`, `gt`, `ge`, `lt`, `le` (string comparison is
//!   case-sensitive, as in the reference server)
//! * Literals: `'string'` (`''` escapes a quote), numbers, `true`, `false`, `null`
//! * Property paths: `Name`, `Attributes/Caption`
//! * Lambdas over navigation collections: `Parents/any(p: p/Name eq 'Q1')`, `all`
//! * Functions: `startswith`, `endswith`, `contains`, `substringof`, `tolower`,
//!   `toupper`, `trim`, `length`, `indexof`, `substring`, `concat`

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Lit(Val),
    /// An integer literal (`3`, as against `3.0` or `3e0`): `div` of
    /// two integers gives the whole part, as OData has it.
    Int(f64),
    /// Property path; the first segment may name a lambda variable.
    Path(Vec<String>),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp(CmpOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    /// `isof(Type)`: whether the item is of a type; `isof(value, Type)`:
    /// whether a value is. The type as written, without its namespace.
    IsOf(Option<Box<Expr>>, String),
    /// `add`, `sub`, `mul`, `div`, `mod`.
    Arith(ArithOp, Box<Expr>, Box<Expr>),
    Lambda {
        any: bool,
        nav: Vec<String>,
        var: String,
        body: Box<Expr>,
    },
    /// A path or a lambda read through a type (`<alias>.NativeView/Rows`):
    /// each type with the number of the path's segments before it, and the
    /// path or lambda without them. What is not of the type has no value
    /// there (null), and nothing to range over.
    Cast(Vec<(usize, String)>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CmpOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
}

impl Val {
    pub(crate) fn from_json(v: &Value) -> Val {
        match v {
            Value::Bool(b) => Val::Bool(*b),
            Value::Number(n) => Val::Num(n.as_f64().unwrap_or(0.0)),
            Value::String(s) => Val::Str(s.clone()),
            _ => Val::Null,
        }
    }

    fn truthy(&self) -> bool {
        matches!(self, Val::Bool(true))
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    /// A number, and whether it is written as an integer.
    Num(f64, bool),
    LParen,
    RParen,
    Comma,
    Slash,
    Colon,
    /// `-` before an operand that is no number literal.
    Minus,
}

fn tokenize(s: &str) -> Result<Vec<(usize, Tok)>, String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        match c {
            c if c.is_whitespace() => i += 1,
            '(' => {
                out.push((start, Tok::LParen));
                i += 1
            }
            ')' => {
                out.push((start, Tok::RParen));
                i += 1
            }
            ',' => {
                out.push((start, Tok::Comma));
                i += 1
            }
            '/' => {
                out.push((start, Tok::Slash));
                i += 1
            }
            ':' => {
                out.push((start, Tok::Colon));
                i += 1
            }
            '-' if !chars.get(i + 1).is_some_and(char::is_ascii_digit) => {
                out.push((start, Tok::Minus));
                i += 1
            }
            '\'' => {
                let mut v = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err(format!("unterminated string at position {start}")),
                        Some('\'') if chars.get(i + 1) == Some(&'\'') => {
                            v.push('\'');
                            i += 2;
                        }
                        Some('\'') => {
                            i += 1;
                            break;
                        }
                        Some(ch) => {
                            v.push(*ch);
                            i += 1;
                        }
                    }
                }
                out.push((start, Tok::Str(v)));
            }
            // A date and time written bare (`2026-03-01T08:00:00Z`), as
            // clients of the reference server write it: the text of it.
            c if c.is_ascii_digit() && chars.get(i + 4) == Some(&'-') && instant_at(&chars[i..]).is_some() => {
                i += instant_at(&chars[i..]).unwrap_or(1);
                out.push((start, Tok::Str(chars[start..i].iter().collect())));
            }
            c if c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit())) => {
                i += 1;
                // (An exponent may have a sign: `25e-1`, `1E+6`.)
                while i < chars.len()
                    && (chars[i].is_ascii_digit()
                        || matches!(chars[i], '.' | 'e' | 'E')
                        || matches!(chars[i], '+' | '-') && matches!(chars[i - 1], 'e' | 'E'))
                {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let n: f64 = text.parse().map_err(|_| format!("invalid number '{text}'"))?;
                let integer = !text.contains(['.', 'e', 'E']);
                out.push((start, Tok::Num(n, integer)));
            }
            c if c.is_alphanumeric() || c == '_' || c == '$' => {
                while i < chars.len() && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '$' | '.')) {
                    i += 1;
                }
                out.push((start, Tok::Ident(chars[start..i].iter().collect())));
            }
            other => return Err(format!("unexpected character '{other}' at position {start}")),
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<(usize, Tok)>,
    pos: usize,
    /// How deep the expression being read is nested.
    depth: usize,
    /// How many operators deep the expression just read is: the operators
    /// stacked on its deepest operand.
    height: usize,
}

/// The deepest a filter's expressions nest (parentheses, `not`): a request
/// must not be able to take the thread's stack (which ends the server).
const MAX_NESTING: usize = 64;

/// The most operators stacked on one operand (`a + b + c + ...` stacks one
/// per `+` on `a`): the tree of such a chain is as deep as it is long, and
/// a filter walked, copied and dropped a level at a time must not be able to
/// take the thread's stack.
const MAX_CHAIN: usize = 2000;

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|(_, t)| t)
    }

    fn peek_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case(w))
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).map(|(_, t)| t.clone());
        self.pos += 1;
        t
    }

    fn err(&self, what: &str) -> String {
        let at = self.toks.get(self.pos).map(|(p, _)| *p).unwrap_or(usize::MAX);
        if at == usize::MAX {
            format!("Syntax error at end of $filter: {what}")
        } else {
            format!("Syntax error at position {at} in $filter: {what}")
        }
    }

    fn expect(&mut self, t: Tok, what: &str) -> Result<(), String> {
        if self.peek() == Some(&t) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(what))
        }
    }

    fn or(&mut self) -> Result<Expr, String> {
        self.nested(Self::or_inner)
    }

    /// Reads one level deeper (refused past `MAX_NESTING`).
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> Result<Expr, String>) -> Result<Expr, String> {
        if self.depth >= MAX_NESTING {
            return Err(self.err("the expression is nested too deeply"));
        }
        self.depth += 1;
        let outer = std::mem::take(&mut self.height);
        let e = f(self);
        self.height = self.height.max(outer);
        self.depth -= 1;
        e
    }

    /// Reads the right operand of an operator whose left one is `h`
    /// operators deep, and counts the operator (refused past `MAX_CHAIN`).
    fn right(&mut self, h: &mut usize, f: impl FnOnce(&mut Self) -> Result<Expr, String>) -> Result<Expr, String> {
        self.height = 0;
        let e = f(self)?;
        *h = (*h).max(self.height) + 1;
        self.height = *h;
        if *h > MAX_CHAIN {
            return Err(self.err("the expression has too many operators in a row"));
        }
        Ok(e)
    }

    fn or_inner(&mut self) -> Result<Expr, String> {
        let mut l = self.and()?;
        let mut h = self.height;
        while self.peek_word("or") {
            self.pos += 1;
            l = Expr::Or(Box::new(l), Box::new(self.right(&mut h, Self::and)?));
        }
        Ok(l)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut l = self.cmp()?;
        let mut h = self.height;
        while self.peek_word("and") {
            self.pos += 1;
            l = Expr::And(Box::new(l), Box::new(self.right(&mut h, Self::cmp)?));
        }
        Ok(l)
    }

    /// `not` or `-` of an operand: they bind tighter than any binary
    /// operator (OData's precedence), so `not Level eq 1` is `(not Level)
    /// eq 1`, and `-Index mul 2` is `(-Index) mul 2`.
    fn unary(&mut self) -> Result<Expr, String> {
        if self.peek_word("not") {
            self.pos += 1;
            return Ok(Expr::Not(Box::new(self.nested(Self::unary)?)));
        }
        if self.peek() == Some(&Tok::Minus) {
            self.pos += 1;
            let x = self.nested(Self::unary)?;
            return Ok(Expr::Arith(ArithOp::Sub, Box::new(Expr::Int(0.0)), Box::new(x)));
        }
        self.primary()
    }

    /// Sums and differences of `term`s.
    fn sum(&mut self) -> Result<Expr, String> {
        let mut l = self.term()?;
        let mut h = self.height;
        loop {
            let op = match self.peek() {
                Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("add") => ArithOp::Add,
                Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("sub") => ArithOp::Sub,
                _ => return Ok(l),
            };
            self.pos += 1;
            l = Expr::Arith(op, Box::new(l), Box::new(self.right(&mut h, Self::term)?));
        }
    }

    /// Products and quotients.
    fn term(&mut self) -> Result<Expr, String> {
        let mut l = self.unary()?;
        let mut h = self.height;
        loop {
            let op = match self.peek() {
                Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("mul") => ArithOp::Mul,
                Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("div") => ArithOp::Div,
                Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("mod") => ArithOp::Mod,
                _ => return Ok(l),
            };
            self.pos += 1;
            l = Expr::Arith(op, Box::new(l), Box::new(self.right(&mut h, Self::unary)?));
        }
    }

    /// The comparison operator next, of the equality (`eq`, `ne`) or the
    /// relational ones.
    fn cmp_op(&self, equality: bool) -> Option<CmpOp> {
        let Some(Tok::Ident(w)) = self.peek() else { return None };
        let op = match w.to_ascii_lowercase().as_str() {
            "eq" => CmpOp::Eq,
            "ne" => CmpOp::Ne,
            "gt" => CmpOp::Gt,
            "ge" => CmpOp::Ge,
            "lt" => CmpOp::Lt,
            "le" => CmpOp::Le,
            _ => return None,
        };
        (matches!(op, CmpOp::Eq | CmpOp::Ne) == equality).then_some(op)
    }

    /// Equality comparisons of relational ones, left to right (OData's
    /// precedence: `Level eq 0 eq true` is `(Level eq 0) eq true`).
    fn cmp(&mut self) -> Result<Expr, String> {
        let mut l = self.relational()?;
        let mut h = self.height;
        while let Some(op) = self.cmp_op(true) {
            self.pos += 1;
            l = Expr::Cmp(op, Box::new(l), Box::new(self.right(&mut h, Self::relational)?));
        }
        Ok(l)
    }

    /// `gt`, `ge`, `lt`, `le` of sums, left to right.
    fn relational(&mut self) -> Result<Expr, String> {
        let mut l = self.sum()?;
        let mut h = self.height;
        while let Some(op) = self.cmp_op(false) {
            self.pos += 1;
            l = Expr::Cmp(op, Box::new(l), Box::new(self.right(&mut h, Self::sum)?));
        }
        Ok(l)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Tok::LParen) => {
                let e = self.or()?;
                self.expect(Tok::RParen, "expecting ')'")?;
                Ok(e)
            }
            Some(Tok::Str(s)) => Ok(Expr::Lit(Val::Str(s))),
            Some(Tok::Num(n, true)) => Ok(Expr::Int(n)),
            Some(Tok::Num(n, false)) => Ok(Expr::Lit(Val::Num(n))),
            Some(Tok::Ident(w)) => {
                match w.to_ascii_lowercase().as_str() {
                    "true" => return Ok(Expr::Lit(Val::Bool(true))),
                    "false" => return Ok(Expr::Lit(Val::Bool(false))),
                    "null" => return Ok(Expr::Lit(Val::Null)),
                    _ => {}
                }
                if self.peek() == Some(&Tok::LParen) {
                    self.pos += 1;
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.or()?);
                            if self.peek() == Some(&Tok::Comma) {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect(Tok::RParen, "expecting ')'")?;
                    // (Known with its arguments counted as it is read, as on the
                    // reference server: also where it would not be worked out.)
                    let name = w.to_ascii_lowercase();
                    if name == "isof" {
                        // (Its last argument names a type, and is no path.)
                        let named = match args.pop() {
                            Some(Expr::Path(p)) if p.len() == 1 && args.len() <= 1 => type_named(&p[0]),
                            Some(_) if args.len() <= 1 => return Err(self.err("isof takes the name of a type")),
                            _ => return Err(format!("Incorrect number of parameters specified to function {w}.")),
                        };
                        return Ok(Expr::IsOf(args.pop().map(Box::new), named));
                    }
                    match arities(&name) {
                        None => return Err(format!("Function {w} unknown or currently not supported!")),
                        Some(n) if !n.contains(&args.len()) => {
                            return Err(format!("Incorrect number of parameters specified to function {w}."))
                        }
                        Some(_) => {}
                    }
                    return Ok(Expr::Call(name, args));
                }
                // A type the path is read as (`<alias>.NativeView/Rows`) is
                // kept beside the path, with its place in it.
                let cast = is_cast(&w) && self.peek() == Some(&Tok::Slash);
                let mut casts = if cast { vec![(0, type_named(&w))] } else { Vec::new() };
                let through = |casts: Vec<(usize, String)>, read: Expr| {
                    if casts.is_empty() {
                        read
                    } else {
                        Expr::Cast(casts, Box::new(read))
                    }
                };
                let mut path = if cast { Vec::new() } else { vec![w] };
                while self.peek() == Some(&Tok::Slash) {
                    self.pos += 1;
                    let Some(Tok::Ident(seg)) = self.next() else {
                        return Err(self.err("expecting a property name"));
                    };
                    let lower = seg.to_ascii_lowercase();
                    if (lower == "any" || lower == "all") && self.peek() == Some(&Tok::LParen) {
                        self.pos += 1;
                        // (`any()`: whether there is one.)
                        if lower == "any" && self.peek() == Some(&Tok::RParen) {
                            self.pos += 1;
                            let body = Box::new(Expr::Lit(Val::Bool(true)));
                            return Ok(through(casts, Expr::Lambda { any: true, nav: path, var: String::new(), body }));
                        }
                        let Some(Tok::Ident(var)) = self.next() else {
                            return Err(self.err("expecting a lambda variable"));
                        };
                        self.expect(Tok::Colon, "expecting ':'")?;
                        let body = self.or()?;
                        self.expect(Tok::RParen, "expecting ')'")?;
                        let ranged = Expr::Lambda { any: lower == "any", nav: path, var, body: Box::new(body) };
                        return Ok(through(casts, ranged));
                    }
                    if is_cast(&seg) && self.peek() == Some(&Tok::Slash) {
                        casts.push((path.len(), type_named(&seg)));
                    } else {
                        path.push(seg);
                    }
                }
                if path.is_empty() {
                    return Err(self.err("expecting a property name"));
                }
                Ok(through(casts, Expr::Path(path)))
            }
            _ => Err(self.err("expecting an expression")),
        }
    }
}

/// Whether a path segment names a type (`<alias>.NativeView`,
/// `<namespace>.NativeView`): a qualified name, which no property is.
fn is_cast(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    [crate::compat::SCHEMA_ALIAS, crate::compat::TYPE_NAMESPACE].iter().any(|q| {
        lower.strip_prefix(&q.to_ascii_lowercase()).is_some_and(|rest| rest.len() > 1 && rest.starts_with('.'))
    })
}

/// The name of a type as `isof` compares it: without its namespace, in
/// lower case (`Edm.String` -> `string`).
fn type_named(written: &str) -> String {
    written.rsplit('.').next().unwrap_or(written).to_ascii_lowercase()
}

/// How many bytes at the start of `b` are a date and time in UTC,
/// `YYYY-MM-DDTHH:MM:SS[.fraction]Z`; none if it does not start with one.
fn instant_len(b: &[u8]) -> Option<usize> {
    const SHAPE: &[u8] = b"dddd-dd-ddTdd:dd:dd";
    if b.len() <= SHAPE.len() || b[4] != b'-' || b[10] != b'T' {
        return None;
    }
    let fits = SHAPE.iter().zip(b).all(|(s, ch)| match s {
        b'd' => ch.is_ascii_digit(),
        other => ch == other,
    });
    if !fits {
        return None;
    }
    let mut n = SHAPE.len();
    if b[n] == b'.' {
        let digits = b[n + 1..].iter().take_while(|ch| ch.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        n += 1 + digits;
    }
    (b.get(n) == Some(&b'Z')).then_some(n + 1)
}

/// The same of characters (of a filter being read).
fn instant_at(c: &[char]) -> Option<usize> {
    let bytes: Vec<u8> = c.iter().take(40).map(|ch| if ch.is_ascii() { *ch as u8 } else { 0 }).collect();
    instant_len(&bytes)
}

/// The whole seconds and the fraction's digits of a text that is a date
/// and time in UTC.
fn instant(s: &str) -> Option<(&str, &str)> {
    (instant_len(s.as_bytes()) == Some(s.len())).then(|| (&s[..19], s[19..s.len() - 1].trim_start_matches('.')))
}

/// Two texts that are both dates and times in UTC, in time order: the
/// whole seconds, then the fractions as fractions (`...:00.5Z` is after
/// `...:00Z`, which the order of the texts would not say).
fn instants(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let ((whole_a, part_a), (whole_b, part_b)) = (instant(a)?, instant(b)?);
    Some(whole_a.cmp(whole_b).then_with(|| part_a.trim_end_matches('0').cmp(part_b.trim_end_matches('0'))))
}

pub fn parse(s: &str) -> Result<Expr, String> {
    let mut p = Parser { toks: tokenize(s)?, pos: 0, depth: 0, height: 0 };
    let e = p.or()?;
    if p.pos < p.toks.len() {
        return Err(p.err("Expecting end of input."));
    }
    Ok(e)
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

/// Something a filter can be evaluated against.
pub trait Target: Sized {
    /// Value of a property path (`["Attributes","Caption"]`); `None` if the
    /// property does not exist on this type.
    fn property(&self, path: &[String]) -> Option<Value>;
    /// Direct filter value of a property path, avoiding an intermediate JSON
    /// [`Value`] when implemented.
    fn property_val(&self, path: &[String]) -> Option<Val> {
        self.property(path).map(|v| Val::from_json(&v))
    }
    /// Items of a collection navigation property; `None` if unknown.
    fn navigate(&self, name: &str) -> Option<Vec<Self>>;
    /// Whether a property path holds integers (`div` of two gives the
    /// whole part): by default, where its value is written as one.
    fn integral(&self, path: &[String]) -> bool {
        matches!(self.property(path), Some(Value::Number(n)) if !n.is_f64())
    }
    /// What a single-valued navigation property leads to (`Some(None)`:
    /// nothing); `None` if it is no such property.
    fn follow(&self, _name: &str) -> Option<Option<Self>> {
        None
    }
    /// The plain values of a collection property (the element names of a
    /// change): a lambda ranges over them, its variable being the value.
    /// `None` if it is no such property.
    fn values(&self, _name: &str) -> Option<Vec<Val>> {
        None
    }
    /// Whether this is of the type named (`isof`; the name without its
    /// namespace, in lower case). `None`: types are not told apart here.
    fn is_of(&self, _named: &str) -> Option<bool> {
        None
    }
}

/// The value of a property path of `t`, through single-valued navigation
/// properties (`Hierarchy/Name`; null where one leads nowhere).
fn path_val<T: Target>(t: &T, path: &[String]) -> Result<Val, InvalidRequest> {
    // The number of a collection's items.
    if let [nav, count] = path {
        if count == "$count" {
            return Ok(Val::Num(t.navigate(nav).ok_or(InvalidRequest)?.len() as f64));
        }
    }
    if let [first, rest @ ..] = path {
        if !rest.is_empty() {
            match t.follow(first) {
                Some(Some(next)) => return path_val(&next, rest),
                Some(None) => return Ok(Val::Null),
                None => {}
            }
        }
    }
    t.property_val(path).ok_or(InvalidRequest)
}

/// Whether a property path of `t` holds integers (see `path_val`).
fn path_integral<T: Target>(t: &T, path: &[String]) -> bool {
    match path {
        [_, count] if count == "$count" => true,
        [first, rest @ ..] if !rest.is_empty() => match t.follow(first) {
            Some(Some(next)) => path_integral(&next, rest),
            Some(None) => false,
            None => t.integral(path),
        },
        _ => !path.is_empty() && t.integral(path),
    }
}

pub struct InvalidRequest;

struct Env<'a, T> {
    it: &'a T,
    vars: Vec<(String, &'a T)>,
    /// Lambda variables that range over plain values.
    values: Vec<(String, Val)>,
}

pub fn evaluate<T: Target>(e: &Expr, it: &T) -> Result<bool, InvalidRequest> {
    let env = Env { it, vars: Vec::new(), values: Vec::new() };
    match eval(e, &env)? {
        // (A number or text is no condition.)
        Val::Num(_) | Val::Str(_) => Err(InvalidRequest),
        v => Ok(v.truthy()),
    }
}

/// Every property path an expression names, each segment of it (lambda
/// navigations and bodies included): what a filter or an order may read,
/// known before it reads anything.
pub fn paths(e: &Expr, f: &mut impl FnMut(&[String])) {
    match e {
        Expr::Lit(_) | Expr::Int(_) => {}
        Expr::Path(p) => f(p),
        Expr::Not(a) => paths(a, f),
        Expr::And(a, b) | Expr::Or(a, b) | Expr::Cmp(_, a, b) | Expr::Arith(_, a, b) => {
            paths(a, f);
            paths(b, f);
        }
        Expr::Call(_, args) => args.iter().for_each(|a| paths(a, f)),
        Expr::IsOf(value, _) => value.iter().for_each(|v| paths(v, f)),
        Expr::Cast(_, read) => paths(read, f),
        Expr::Lambda { nav, body, .. } => {
            f(nav);
            paths(body, f);
        }
    }
}

/// Evaluates an expression to a value (used by `$orderby`).
pub fn evaluate_value<T: Target>(e: &Expr, it: &T) -> Result<Val, InvalidRequest> {
    let env = Env { it, vars: Vec::new(), values: Vec::new() };
    eval(e, &env)
}

/// Total order for `$orderby`: nulls first, then booleans, numbers and
/// strings (ordinal, case-sensitive).
pub fn order(a: &Val, b: &Val) -> std::cmp::Ordering {
    fn rank(v: &Val) -> u8 {
        match v {
            Val::Null => 0,
            Val::Bool(_) => 1,
            Val::Num(_) => 2,
            Val::Str(_) => 3,
        }
    }
    match (a, b) {
        (Val::Bool(x), Val::Bool(y)) => x.cmp(y),
        (Val::Num(x), Val::Num(y)) => x.total_cmp(y),
        (Val::Str(x), Val::Str(y)) => x.cmp(y),
        _ => rank(a).cmp(&rank(b)),
    }
}

fn eval<T: Target>(e: &Expr, env: &Env<'_, T>) -> Result<Val, InvalidRequest> {
    // Operators in a row are as deep as the row is long.
    if matches!(e, Expr::And(..) | Expr::Or(..) | Expr::Arith(..) | Expr::Cmp(..)) {
        return saltydb_core::with_stack(|| eval_node(e, env));
    }
    eval_node(e, env)
}

fn eval_node<T: Target>(e: &Expr, env: &Env<'_, T>) -> Result<Val, InvalidRequest> {
    Ok(match e {
        Expr::Lit(v) => v.clone(),
        Expr::Int(n) => Val::Num(*n),
        Expr::Path(path) => {
            // (A variable that stands for a plain value, named alone.)
            if let ([_], Some((_, v))) = (&path[..], env.values.iter().rev().find(|(n, _)| *n == path[0])) {
                return Ok(v.clone());
            }
            let (target, rest) = match env.vars.iter().rev().find(|(n, _)| *n == path[0]) {
                Some((_, t)) => (*t, &path[1..]),
                None => (env.it, &path[..]),
            };
            if rest.is_empty() {
                return Err(InvalidRequest);
            }
            path_val(target, rest)?
        }
        Expr::Cast(casts, read) => {
            let path = match &**read {
                Expr::Path(path) | Expr::Lambda { nav: path, .. } => path,
                _ => return Err(InvalidRequest),
            };
            for (at, named) in casts {
                if !cast_holds(path, *at, named, env)? {
                    // (Not of the type: no value, and nothing to range over.)
                    return Ok(match &**read {
                        Expr::Lambda { any, .. } => Val::Bool(!*any),
                        _ => Val::Null,
                    });
                }
            }
            eval(read, env)?
        }
        // (Of the item itself, or of the item a lambda variable stands for.)
        Expr::IsOf(None, named) => Val::Bool(env.it.is_of(named).ok_or(InvalidRequest)?),
        Expr::IsOf(Some(value), named) => {
            let v = eval(value, env)?;
            Val::Bool(match named.as_str() {
                "string" => matches!(v, Val::Str(_)),
                "boolean" => matches!(v, Val::Bool(_)),
                "double" | "single" | "decimal" => matches!(v, Val::Num(_)),
                "int32" | "int64" | "int16" | "byte" | "sbyte" => matches!(v, Val::Num(n) if n.fract() == 0.0),
                _ => return Err(InvalidRequest),
            })
        }
        Expr::Not(x) => Val::Bool(!eval(x, env)?.truthy()),
        Expr::And(a, b) => Val::Bool(eval(a, env)?.truthy() && eval(b, env)?.truthy()),
        Expr::Or(a, b) => Val::Bool(eval(a, env)?.truthy() || eval(b, env)?.truthy()),
        Expr::Cmp(op, a, b) => Val::Bool(compare(*op, &eval(a, env)?, &eval(b, env)?)),
        Expr::Arith(op, a, b) => {
            let (Val::Num(x), Val::Num(y)) = (eval(a, env)?, eval(b, env)?) else { return Err(InvalidRequest) };
            match op {
                ArithOp::Add => Val::Num(x + y),
                ArithOp::Sub => Val::Num(x - y),
                ArithOp::Mul => Val::Num(x * y),
                _ if y == 0.0 => return Err(InvalidRequest),
                // (Of two integers, the whole part; of doubles, whole ones
                // too, the quotient.)
                ArithOp::Div if integral(a, env) && integral(b, env) => Val::Num((x / y).trunc()),
                ArithOp::Div => Val::Num(x / y),
                ArithOp::Mod => Val::Num(x % y),
            }
        }
        Expr::Lambda { any, nav, var, body } => {
            let (target, rest) = match env.vars.iter().rev().find(|(n, _)| *n == nav[0]) {
                Some((_, t)) => (*t, &nav[1..]),
                None => (env.it, &nav[..]),
            };
            if rest.len() != 1 {
                return Err(InvalidRequest);
            }
            let (items, plain) = match target.navigate(&rest[0]) {
                Some(items) => (items, Vec::new()),
                None => (Vec::new(), target.values(&rest[0]).ok_or(InvalidRequest)?),
            };
            let mut result = !*any;
            for value in plain {
                let mut values = env.values.clone();
                values.push((var.clone(), value));
                let inner = Env { it: env.it, vars: env.vars.clone(), values };
                let hit = eval(body, &inner)?.truthy();
                if *any && hit {
                    result = true;
                    break;
                }
                if !*any && !hit {
                    result = false;
                    break;
                }
            }
            for item in &items {
                let mut vars: Vec<(String, &T)> = env.vars.clone();
                vars.push((var.clone(), item));
                let inner = Env { it: env.it, vars, values: env.values.clone() };
                let hit = eval(body, &inner)?.truthy();
                if *any && hit {
                    result = true;
                    break;
                }
                if !*any && !hit {
                    result = false;
                    break;
                }
            }
            Val::Bool(result)
        }
        Expr::Call(name, args) => {
            let vals: Vec<Val> = args.iter().map(|a| eval(a, env)).collect::<Result<_, _>>()?;
            call(name, &vals)?
        }
    })
}

/// Whether what the first `at` segments of a path lead to is of the type
/// named: the item itself (no segment), the item a lambda variable stands
/// for, or what single-valued navigation properties lead to from there.
/// Where types are not told apart, it is.
fn cast_holds<T: Target>(path: &[String], at: usize, named: &str, env: &Env<'_, T>) -> Result<bool, InvalidRequest> {
    let (start, mut walked) = match env.vars.iter().rev().find(|(n, _)| at > 0 && path.first() == Some(n)) {
        Some((_, t)) => (*t, 1),
        None => (env.it, 0),
    };
    let mut held: Option<T> = None;
    while walked < at {
        let from = held.as_ref().unwrap_or(start);
        match from.follow(&path[walked]).ok_or(InvalidRequest)? {
            Some(next) => held = Some(next),
            None => return Ok(false),
        }
        walked += 1;
    }
    Ok(held.as_ref().unwrap_or(start).is_of(named).unwrap_or(true))
}

/// Whether an expression gives an integer: an integer literal, a property
/// of an integer type, `length`, `indexof`, a count, and arithmetic of
/// integers.
fn integral<T: Target>(e: &Expr, env: &Env<'_, T>) -> bool {
    match e {
        Expr::Int(_) => true,
        Expr::Path(path) => {
            let (target, rest) = match env.vars.iter().rev().find(|(n, _)| *n == path[0]) {
                Some((_, t)) => (*t, &path[1..]),
                None => (env.it, &path[..]),
            };
            path_integral(target, rest)
        }
        Expr::Arith(_, a, b) => integral(a, env) && integral(b, env),
        Expr::Cast(_, read) => integral(read, env),
        Expr::Call(name, _) => matches!(name.as_str(), "length" | "indexof"),
        _ => false,
    }
}

fn compare(op: CmpOp, a: &Val, b: &Val) -> bool {
    use std::cmp::Ordering;
    let ord = match (a, b) {
        (Val::Num(x), Val::Num(y)) => x.partial_cmp(y),
        (Val::Str(x), Val::Str(y)) => Some(instants(x, y).unwrap_or_else(|| x.cmp(y))),
        (Val::Bool(x), Val::Bool(y)) => Some(x.cmp(y)),
        (Val::Null, Val::Null) => Some(Ordering::Equal),
        _ => None,
    };
    match (op, ord) {
        (CmpOp::Eq, o) => o == Some(Ordering::Equal),
        (CmpOp::Ne, o) => o != Some(Ordering::Equal),
        (_, None) => false,
        (CmpOp::Gt, Some(o)) => o == Ordering::Greater,
        (CmpOp::Ge, Some(o)) => o != Ordering::Less,
        (CmpOp::Lt, Some(o)) => o == Ordering::Less,
        (CmpOp::Le, Some(o)) => o != Ordering::Greater,
    }
}

fn s(v: &Val) -> Option<&str> {
    match v {
        Val::Str(s) => Some(s),
        _ => None,
    }
}

/// A text upper-cased character by character, a character whose upper case
/// is more than one kept as it is (`ß` stays `ß`, as on the reference
/// server, where the full mapping makes it `SS`).
fn upper_one_to_one(x: &str) -> String {
    x.chars()
        .map(|c| {
            let mut m = c.to_uppercase();
            match (m.next(), m.next()) {
                (Some(one), None) => one,
                _ => c,
            }
        })
        .collect()
}

/// How many arguments a function takes (`None`: no such function).
fn arities(name: &str) -> Option<&'static [usize]> {
    Some(match name {
        "startswith" | "endswith" | "contains" | "substringof" | "indexof" | "concat" => &[2],
        "tolower" | "toupper" | "trim" | "length" => &[1],
        "substring" => &[2, 3],
        "replace" => &[3],
        _ => return None,
    })
}

fn call(name: &str, a: &[Val]) -> Result<Val, InvalidRequest> {
    let arity = |n: usize| {
        if a.len() == n {
            Ok(())
        } else {
            Err(InvalidRequest)
        }
    };
    Ok(match name {
        "startswith" | "endswith" | "contains" => {
            arity(2)?;
            match (s(&a[0]), s(&a[1])) {
                (Some(x), Some(y)) => Val::Bool(match name {
                    "startswith" => x.starts_with(y),
                    "endswith" => x.ends_with(y),
                    _ => x.contains(y),
                }),
                _ => Val::Bool(false),
            }
        }
        "substringof" => {
            arity(2)?;
            match (s(&a[0]), s(&a[1])) {
                (Some(sub), Some(x)) => Val::Bool(x.contains(sub)),
                _ => Val::Bool(false),
            }
        }
        "tolower" | "toupper" | "trim" => {
            arity(1)?;
            match s(&a[0]) {
                Some(x) => Val::Str(match name {
                    "tolower" => x.to_lowercase(),
                    "toupper" => upper_one_to_one(x),
                    _ => x.trim().to_string(),
                }),
                None => Val::Null,
            }
        }
        "length" => {
            arity(1)?;
            s(&a[0]).map(|x| Val::Num(x.chars().count() as f64)).unwrap_or(Val::Null)
        }
        "indexof" => {
            arity(2)?;
            match (s(&a[0]), s(&a[1])) {
                (Some(x), Some(y)) => Val::Num(match x.find(y) {
                    Some(byte) => x[..byte].chars().count() as f64,
                    None => -1.0,
                }),
                _ => Val::Null,
            }
        }
        "substring" => {
            if a.len() != 2 && a.len() != 3 {
                return Err(InvalidRequest);
            }
            let Some(x) = s(&a[0]) else {
                return Ok(Val::Null);
            };
            let Val::Num(start) = a[1] else {
                return Err(InvalidRequest);
            };
            // (A start before the first character gives the empty text, as
            // on the reference server.)
            if start < 0.0 {
                return Ok(Val::Str(String::new()));
            }
            let chars: Vec<char> = x.chars().collect();
            let start = (start as usize).min(chars.len());
            let end = match a.get(2) {
                Some(Val::Num(n)) => start.saturating_add(n.max(0.0) as usize).min(chars.len()),
                Some(_) => return Err(InvalidRequest),
                None => chars.len(),
            };
            Val::Str(chars[start..end].iter().collect())
        }
        // (Every occurrence, as written: the case counts.)
        "replace" => {
            arity(3)?;
            match (s(&a[0]), s(&a[1]), s(&a[2])) {
                (Some(x), Some(from), Some(to)) if !from.is_empty() => Val::Str(x.replace(from, to)),
                (Some(x), Some(_), Some(_)) => Val::Str(x.to_string()),
                _ => Val::Null,
            }
        }
        "concat" => {
            arity(2)?;
            match (s(&a[0]), s(&a[1])) {
                (Some(x), Some(y)) => Val::Str(format!("{x}{y}")),
                _ => Val::Null,
            }
        }
        _ => return Err(InvalidRequest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Dates and times in UTC are ordered as times: a fraction of a second
    /// is after the whole second, however the texts would be ordered.
    #[test]
    fn dates_and_times_are_ordered_as_times() {
        use std::cmp::Ordering::*;
        for (a, b, expected) in [
            ("2026-03-01T08:00:00Z", "2026-03-01T08:00:00.5Z", Less),
            ("2026-03-01T08:00:00.50Z", "2026-03-01T08:00:00.5Z", Equal),
            ("2026-03-01T08:00:00.000Z", "2026-03-01T08:00:00Z", Equal),
            ("2026-03-01T08:00:00.123456Z", "2026-03-01T08:00:00.2Z", Less),
            ("2026-03-01T08:00:01Z", "2026-03-01T08:00:00.999Z", Greater),
            ("2025-12-31T23:59:59Z", "2026-01-01T00:00:00Z", Less),
        ] {
            assert_eq!(instants(a, b), Some(expected), "{a} {b}");
            let lit = |t: &str| Val::Str(t.to_string());
            assert_eq!(compare(CmpOp::Lt, &lit(a), &lit(b)), expected == Less, "{a} {b}");
            assert_eq!(compare(CmpOp::Ge, &lit(a), &lit(b)), expected != Less, "{a} {b}");
        }
        // What is not both: the texts.
        for (a, b) in
            [("2026-03-01", "2026-03-01T08:00:00Z"), ("abc", "2026-03-01T08:00:00Z"), ("2026-03-01T08:00:00.Z", "x")]
        {
            assert_eq!(instants(a, b), None, "{a} {b}");
        }
        // Written bare in a filter, it is its text.
        assert_eq!(
            parse("TimeStamp ge 2026-03-01T08:00:00.5Z").unwrap(),
            parse("TimeStamp ge '2026-03-01T08:00:00.5Z'").unwrap()
        );
        assert!(parse("TimeStamp ge 2026-03-01T08:00:00").is_err());
        // (A date alone is none.)
        assert!(parse("TimeStamp ge 2026-03-01").is_err());
    }

    /// Filters changed at random (`saltydb_core::garbled_text`, the same on
    /// every run) are parsed or refused: none stops the parser, however
    /// deep what a change nests.
    #[test]
    fn filters_changed_at_random_are_parsed_or_refused() {
        let corpus = [
            "Name eq 'Q1' and (Level gt 0 or not startswith(Name, 'x'))",
            "Parents/any(p: p/Name eq 'Total' and p/Level ge 1) or Components/$count gt 1",
            "contains(tolower(Attributes/Caption), 'north') and length(trim(Name)) le 12",
            "Type eq 3 and indexof(Name, 'a') ne -1 and (Index add 1) mul 2 div 3 mod 5 lt 4.5e2",
            "substring(Name, 1, 2) eq concat('a', 'b') or endswith(toupper(Name), 'Z') or substringof('q', Name)",
        ];
        for text in corpus {
            parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        }
        let mut seed = 0x51A7_5EED_0000_0005u64;
        for n in 0..30_000 {
            let mut text = saltydb_core::garbled_text(&mut seed, corpus[n % corpus.len()]);
            if n % 5 == 0 {
                text = saltydb_core::garbled_text(&mut seed, &text);
            }
            let _ = parse(&text);
        }
    }

    struct T(Value, Vec<T>);

    impl Target for T {
        fn property(&self, path: &[String]) -> Option<Value> {
            let mut v = &self.0;
            for p in path {
                v = v.get(p)?;
            }
            Some(v.clone())
        }
        fn navigate(&self, name: &str) -> Option<Vec<T>> {
            (name == "Parents").then(|| self.1.iter().map(|t| T(t.0.clone(), vec![])).collect())
        }
    }

    fn ev(f: &str, t: &T) -> bool {
        evaluate(&parse(f).unwrap(), t).ok().unwrap()
    }

    /// Operators in a row read into a tree as deep as the row is long: past
    /// a length they are refused (a `$batch` request's address is as long
    /// as its sender likes).
    #[test]
    fn long_chains_are_refused() {
        let t = T(json!({"Name": "January"}), vec![]);
        let chain =
            |word: &str, n: usize| format!("Name eq 'January'{}", format!(" {word} Name eq 'January'").repeat(n));
        let run = |f: String| {
            std::thread::Builder::new()
                .stack_size(2 << 20)
                .spawn(move || parse(&f).map(|_| ()))
                .unwrap()
                .join()
                .unwrap()
        };
        assert!(ev(&chain("or", 1999), &t));
        assert!(ev(&chain("and", 1999), &t));
        // (Comparisons chain too: `a eq b eq c` is `(a eq b) eq c`.)
        assert!(evaluate(&parse(&chain("eq", 999)).unwrap(), &t).is_ok());
        for word in ["or", "and", "eq"] {
            assert!(run(chain(word, 200_000)).is_err_and(|m| m.contains("too many operators")));
        }
    }

    /// A number or text is no condition, as on the reference server.
    #[test]
    fn a_filter_is_a_condition() {
        let t = T(json!({"Name": "January", "Level": 1}), vec![]);
        for f in ["(Level)", "Name", "Level add 1"] {
            assert!(evaluate(&parse(f).unwrap(), &t).is_err(), "{f}");
        }
        assert!(ev("Level eq 1", &t));
    }

    /// Any numbers a request gives a string function: no failure.
    #[test]
    fn substrings_of_any_bounds() {
        let t = T(json!({"Name": "January"}), vec![]);
        assert!(ev("substring(Name,1,1e300) eq 'anuary'", &t));
        assert!(ev("substring(Name,1e300) eq ''", &t));
        assert!(ev("substring(Name,-5,3) eq ''", &t));
        assert!(ev("substring(Name,3,-1) eq ''", &t));
    }

    #[test]
    fn expressions() {
        let t = T(
            json!({"Name": "Jan", "Level": 0, "Type": "Numeric", "Attributes": {"Days": 31}}),
            vec![T(json!({"Name":"Q1"}), vec![])],
        );
        assert!(ev("Name eq 'Jan'", &t));
        assert!(!ev("Name eq 'jan'", &t));
        assert!(ev("tolower(Name) eq 'jan'", &t));
        assert!(ev("startswith(Name,'J') and not (Level gt 0)", &t));
        assert!(ev("Attributes/Days ge 31 or Name eq 'x'", &t));
        assert!(ev("Parents/any(p: p/Name eq 'Q1')", &t));
        assert!(!ev("Parents/all(p: p/Name eq 'Q2')", &t));
        assert!(ev("length(Name) eq 3 and indexof(Name,'a') eq 1", &t));
        assert!(!ev("Name eq null", &t));
        assert!(ev("Type ne 'Consolidated'", &t));
        assert!(evaluate(&parse("Bogus eq 1").unwrap(), &t).is_err());
        assert!(parse("Name in ('a','b')").is_err());
        assert!(parse("Name eq 'it''s'").is_ok());
    }
}
