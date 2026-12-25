//! The reference server rule language: lexer and parser.
//!
//! ```text
//! SKIPCHECK;                       # accepted, ignored (rules need no feeders)
//! ['Revenue'] = N: ['Units'] * ['Price'];
//! ['Region':'Total', 'Price'] = C: 99;
//! ['Comment'] = S: 'Region ' | !Region;
//! FEEDERS;                         # everything after this is ignored
//! ```
//!
//! Operators, lowest precedence first: `%` (or), `&` (and), `~` (not),
//! comparisons (`=`, `<>`, `<`, `>`, `<=`, `>=`, and the string forms `@=`,
//! `@<>`, `@<`, `@>`, `@<=`, `@>=`), `|` (concatenation), `+ -`, `* / \`,
//! `^`, unary minus.

#[derive(Debug, Clone, PartialEq)]
pub enum Qualifier {
    /// No qualifier: numeric cells at every level.
    Any,
    /// `N:` leaf numeric cells.
    Leaf,
    /// `C:` consolidated numeric cells.
    Consolidated,
    /// `S:` string cells.
    Str,
}

/// One element reference of an area or cell reference: `'e'`,
/// `'Dim':'e'` or (areas only) `{'a','b'}` / `'Dim':{'a','b'}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ElemRef {
    pub dim: Option<String>,
    /// `'Dimension':'Hierarchy':'Element'`.
    pub hierarchy: Option<String>,
    pub elems: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    SEq,
    SNe,
    SLt,
    SGt,
    SLe,
    SGe,
    Concat,
    Add,
    Sub,
    Mul,
    Div,
    /// `\`: division that yields 0 when dividing by 0 (same as `/` in the reference server).
    SafeDiv,
    Pow,
}

impl Op {
    /// Whether it takes text (concatenation and the text comparisons);
    /// the others take numbers.
    pub fn takes_text(self) -> bool {
        matches!(self, Op::Concat | Op::SEq | Op::SNe | Op::SLt | Op::SGt | Op::SLe | Op::SGe)
    }

    /// How it is written.
    pub fn symbol(self) -> &'static str {
        match self {
            Op::Concat => "|",
            Op::SEq => "@=",
            Op::SNe => "@<>",
            Op::SLt => "@<",
            Op::SGt => "@>",
            Op::SLe => "@<=",
            Op::SGe => "@>=",
            Op::Or => "%",
            Op::And => "&",
            Op::Eq => "=",
            Op::Ne => "<>",
            Op::Lt => "<",
            Op::Gt => ">",
            Op::Le => "<=",
            Op::Ge => ">=",
            Op::Add => "+",
            Op::Sub => "-",
            Op::Mul => "*",
            Op::Div => "/",
            Op::SafeDiv => "\\",
            Op::Pow => "^",
        }
    }
}

/// The comparisons, as `cmp` reads them.
const COMPARISONS: [Op; 12] =
    [Op::Eq, Op::Ne, Op::Lt, Op::Gt, Op::Le, Op::Ge, Op::SEq, Op::SNe, Op::SLt, Op::SGt, Op::SLe, Op::SGe];

#[derive(Debug, Clone, PartialEq)]
pub enum RExpr {
    Num(f64),
    Str(String),
    /// `[...]`: a cell of the same cube with some coordinates replaced.
    Cell(Vec<ElemRef>),
    /// `!Dim`: name of the current element of a dimension (`!Dim:Hierarchy`:
    /// its name where it is one of that hierarchy).
    DimElem(String),
    Neg(Box<RExpr>),
    Not(Box<RExpr>),
    Bin(Op, Box<RExpr>, Box<RExpr>),
    Call(String, Vec<RExpr>),
    Stet,
    Continue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub area: Vec<ElemRef>,
    pub qualifier: Qualifier,
    pub expr: RExpr,
    /// 1-based line of the statement start.
    pub line: usize,
    /// One of the two parts of `[area] = N: a; C: b;` (listed as two
    /// statements, one after the other): a cell of the other kind passes
    /// over it to the statements that follow.
    pub combined: bool,
}

/// A rule syntax or reference error, as the rule check reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleError {
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    /// `!name`
    Bang(String),
    Sym(&'static str),
}

const SYMS: &[&str] = &[
    "@<>", "@<=", "@>=", "<>", "<=", ">=", "=>", "@=", "@<", "@>", "[", "]", "{", "}", "(", ")", ",", ";", ":", "=",
    "+", "-", "*", "/", "\\", "^", "&", "|", "%", "~", "<", ">",
];

/// The tokens of a rules text as they are read. From `FEEDERS` at the
/// start of a statement on nothing is kept: the rules end there, but the
/// rest is still read, so a feeders section that does not lex still fails
/// the text.
struct Tokens {
    t: Vec<(usize, Tok)>,
    at_start: bool,
    feeders: bool,
}

impl Tokens {
    fn push(&mut self, line: usize, tok: Tok) {
        if self.feeders {
            return;
        }
        self.feeders = self.at_start && matches!(&tok, Tok::Ident(w) if w.eq_ignore_ascii_case("FEEDERS"));
        self.at_start = matches!(tok, Tok::Sym(";"));
        if !self.feeders {
            self.t.push((line, tok));
        }
    }
}

/// The text in quotes that starts at `i` (a quote in it is written twice);
/// `i` and `line` are left past it.
fn quoted(src: &str, i: &mut usize, line: &mut usize) -> std::result::Result<String, RuleError> {
    let b = src.as_bytes();
    let mut s = String::new();
    *i += 1;
    loop {
        let Some(&ch) = b.get(*i) else {
            return Err(RuleError { line: *line, message: "unterminated string".into() });
        };
        if ch == b'\'' {
            if b.get(*i + 1) == Some(&b'\'') {
                s.push('\'');
                *i += 2;
                continue;
            }
            *i += 1;
            return Ok(s);
        }
        if ch == b'\n' {
            *line += 1;
        }
        // Keep multi-byte UTF-8 intact.
        let w = utf8_width(ch);
        s.push_str(&src[*i..*i + w]);
        *i += w;
    }
}

/// How much of a text that starts after a `!` names one of the cube's
/// dimensions, when all of it up to what can only follow a name does. A
/// name may hold characters that are operators elsewhere (`!Cost-Center`,
/// `!R&D`) and go on in the next line; the reference server ends it at
/// these characters whatever the cube's dimensions are.
fn dimension_named(rest: &str, dims: &[String]) -> Option<usize> {
    // (Names have at most 255 bytes: room for spaces, and a long text is
    // not gone through again for every `!` in it.)
    const LONGEST: usize = 1024;
    let up_to = |ends: &[u8]| {
        let end = rest.bytes().take(LONGEST).position(|c| ends.contains(&c));
        let end = end.or((rest.len() <= LONGEST).then_some(rest.len()))?;
        dims.iter().any(|d| crate::name::names_equal(d, &rest[..end])).then_some(end)
    };
    // (Or up to an operator, for a name with a character that would end it
    // where no dimension has it: `!Share% & 1 = 1`, `!P#1 & 1 = 1`; or to
    // any, for one with the word of an operator: `!Costs and Sales % 1 = 1`.)
    let ends: [&[u8]; 3] = [b",);|@('\":", b",);|@('\":]\r\n+-*/<>=&\\", BANG_END];
    ends.into_iter().find_map(up_to)
}

/// Whether the word `AND` or `OR`, the operator, stands at `i`.
fn operator_word(b: &[u8], i: usize) -> bool {
    let word = |w: &[u8]| {
        b.get(i..i + w.len()).is_some_and(|x| x.eq_ignore_ascii_case(w))
            && !b.get(i + w.len()).is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | 0x80..))
    };
    i > 0 && b[i - 1].is_ascii_whitespace() && (word(b"AND") || word(b"OR"))
}

/// The tokens of a rules text of a cube with these dimensions (none given:
/// not known, and a `!name` ends at the first operator).
fn lex(src: &str, dims: &[String]) -> std::result::Result<Vec<(usize, Tok)>, RuleError> {
    let mut out = Tokens { t: Vec::new(), at_start: true, feeders: false };
    let b = src.as_bytes();
    let mut i = 0;
    let mut line = 1;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'\'' {
            let s = quoted(src, &mut i, &mut line)?;
            out.push(line, Tok::Str(s));
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            if i < b.len()
                && (b[i] == b'e' || b[i] == b'E')
                && b.get(i + 1).is_some_and(|x| x.is_ascii_digit() || *x == b'-' || *x == b'+')
            {
                i += 2;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let n = src[start..i]
                .parse()
                .map_err(|_| RuleError { line, message: format!("invalid number '{}'", &src[start..i]) })?;
            out.push(line, Tok::Num(n));
            continue;
        }
        if c == b'!' {
            i += 1;
            // The name may follow on a later line (a wrapped rule).
            while i < b.len() && b[i].is_ascii_whitespace() {
                if b[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            // (`!'Company Code'`: any name can be written in quotes.)
            if b.get(i) == Some(&b'\'') {
                let name = quoted(src, &mut i, &mut line)?;
                out.push(line, Tok::Bang(name.trim().to_string()));
                continue;
            }
            let (start, at) = (i, line);
            if let Some(len) = dimension_named(&src[i..], dims) {
                line += src[i..i + len].matches('\n').count();
                i += len;
            }
            // Dimension names may contain spaces (`!Company Code`) and start
            // with a brace (`!}Groups`): read up to the next delimiter,
            // operator or comment, and a hierarchy's after it the same.
            // (One read into a hierarchy's name would be an error nowhere:
            // no such hierarchy, so no text at any element. Nothing but a
            // `!` starts with a brace, so one ends no name of a rule. The
            // feeders are only looked over: there it does, as before, and
            // what follows it is read by itself.)
            while i < b.len()
                && !BANG_END.contains(&b[i])
                && !(i > start && operator_word(b, i))
                && !(out.feeders && b[i] == b'}')
            {
                i += 1;
            }
            let name = src[start..i].split_whitespace().collect::<Vec<_>>().join(" ");
            out.push(at, Tok::Bang(name));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || b[i] >= 0x80) {
                i += 1;
            }
            out.push(line, Tok::Ident(src[start..i].to_string()));
            continue;
        }
        match SYMS.iter().find(|s| src[i..].starts_with(**s)) {
            Some(s) => {
                out.push(line, Tok::Sym(s));
                i += s.len();
            }
            None => return Err(RuleError { line, message: format!("unexpected character '{}'", c as char) }),
        }
    }
    Ok(out.t)
}

fn utf8_width(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

struct P {
    t: Vec<(usize, Tok)>,
    i: usize,
    /// How deep the expression being read is nested.
    depth: usize,
    /// How many operators deep the expression just read is: the operators
    /// stacked on its deepest operand.
    height: usize,
    /// The most operators stacked on one operand anywhere in the text.
    tallest: usize,
}

/// The deepest a rule's expressions nest (parentheses, arguments, signs):
/// rules text must not be able to take the thread's stack. (The stack
/// grows as the text is read, so this bounds the tree, which is walked a
/// level at a time as a row of operators is: at 64 a mapping written as a
/// ladder of a hundred `IF`s did not compile, and a rule that does not
/// compile calculates nothing.)
const MAX_NESTING: usize = 512;

/// The most operators stacked on one operand (`a + b + c + ...` stacks one
/// per `+` on `a`): the tree of such a chain is as deep as it is long, and
/// a rule's expression walked, copied and dropped a level at a time must not be able to
/// take the thread's stack.
const MAX_CHAIN: usize = 2000;

impl P {
    fn line(&self) -> usize {
        self.t.get(self.i).or(self.t.last()).map_or(1, |(l, _)| *l)
    }
    fn err<T>(&self, msg: impl Into<String>) -> std::result::Result<T, RuleError> {
        Err(RuleError { line: self.line(), message: msg.into() })
    }
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i).map(|(_, t)| t)
    }
    fn is_sym(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Sym(x)) if *x == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.is_sym(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, s: &str) -> std::result::Result<(), RuleError> {
        if self.eat(s) {
            Ok(())
        } else {
            self.err(format!("expected '{s}'"))
        }
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(x)) if x.eq_ignore_ascii_case(w))
    }

    fn statements(&mut self) -> std::result::Result<Vec<Statement>, RuleError> {
        let mut out = Vec::new();
        while self.peek().is_some() {
            // Declarations.
            if ["SKIPCHECK", "FEEDSTRINGS", "UNDEFVALS"].iter().any(|w| self.is_word(w)) {
                self.i += 1;
                self.expect(";")?;
                continue;
            }
            let line = self.line();
            let area = self.elem_list(true)?;
            self.expect("=")?;
            let qualifier = match self.peek() {
                Some(Tok::Ident(q)) if matches!(self.t.get(self.i + 1), Some((_, Tok::Sym(":")))) => {
                    let q = match q.to_ascii_uppercase().as_str() {
                        "N" => Qualifier::Leaf,
                        "C" => Qualifier::Consolidated,
                        "S" => Qualifier::Str,
                        other => return self.err(format!("unknown qualifier '{other}:'")),
                    };
                    self.i += 2;
                    q
                }
                _ => Qualifier::Any,
            };
            let expr = self.expr()?;
            self.expect(";")?;
            // `[area] = N: a; C: b;`: one statement with a formula for
            // leaves and one for consolidated cells (in that order only, as
            // on the reference server).
            let second = qualifier == Qualifier::Leaf
                && matches!(self.peek(), Some(Tok::Ident(q)) if q.eq_ignore_ascii_case("C"))
                && matches!(self.t.get(self.i + 1), Some((_, Tok::Sym(":"))));
            out.push(Statement { area: area.clone(), qualifier, expr, line, combined: second });
            if second {
                self.i += 2;
                let expr = self.expr()?;
                self.expect(";")?;
                out.push(Statement { area, qualifier: Qualifier::Consolidated, expr, line, combined: true });
            }
        }
        Ok(out)
    }

    /// `[ref, ref, ...]` (sets allowed in areas).
    fn elem_list(&mut self, area: bool) -> std::result::Result<Vec<ElemRef>, RuleError> {
        self.expect("[")?;
        let mut refs = Vec::new();
        if self.eat("]") {
            return Ok(refs);
        }
        loop {
            refs.push(self.elem_ref(area)?);
            if self.eat("]") {
                break;
            }
            self.expect(",")?;
        }
        Ok(refs)
    }

    fn elem_ref(&mut self, area: bool) -> std::result::Result<ElemRef, RuleError> {
        let first = self.names(area)?;
        if self.eat(":") {
            if first.len() != 1 {
                return self.err("a dimension name cannot be a set");
            }
            let elems = self.names(area)?;
            let dim = first.into_iter().next();
            if self.eat(":") {
                if elems.len() != 1 {
                    return self.err("a hierarchy name cannot be a set");
                }
                let hierarchy = elems.into_iter().next();
                return Ok(ElemRef { dim, hierarchy, elems: self.names(area)? });
            }
            return Ok(ElemRef { dim, hierarchy: None, elems });
        }
        Ok(ElemRef { dim: None, hierarchy: None, elems: first })
    }

    fn names(&mut self, area: bool) -> std::result::Result<Vec<String>, RuleError> {
        if area && self.eat("{") {
            let mut v = Vec::new();
            loop {
                match self.peek().cloned() {
                    Some(Tok::Str(s)) => {
                        self.i += 1;
                        v.push(s);
                    }
                    _ => return self.err("expected an element name"),
                }
                if self.eat("}") {
                    return Ok(v);
                }
                self.expect(",")?;
            }
        }
        match self.peek().cloned() {
            Some(Tok::Str(s)) => {
                self.i += 1;
                Ok(vec![s])
            }
            // An unquoted dimension qualifier: `Dim:'e'`.
            Some(Tok::Ident(s)) if matches!(self.t.get(self.i + 1), Some((_, Tok::Sym(":")))) => {
                self.i += 1;
                Ok(vec![s])
            }
            _ => self.err("expected an element name in quotes"),
        }
    }

    fn expr(&mut self) -> std::result::Result<RExpr, RuleError> {
        self.nested(Self::or)
    }
    /// Reads one level deeper (refused past `MAX_NESTING`).
    fn nested(
        &mut self,
        f: impl FnOnce(&mut Self) -> std::result::Result<RExpr, RuleError>,
    ) -> std::result::Result<RExpr, RuleError> {
        if self.depth >= MAX_NESTING {
            return self.err("the expression is nested too deeply");
        }
        self.depth += 1;
        let outer = std::mem::take(&mut self.height);
        let e = crate::with_stack(|| f(self));
        self.height = self.height.max(outer);
        self.depth -= 1;
        e
    }
    /// Reads the right operand of an operator whose left one is `h`
    /// operators deep, and counts the operator (refused past `MAX_CHAIN`).
    fn right(
        &mut self,
        h: &mut usize,
        f: impl FnOnce(&mut Self) -> std::result::Result<RExpr, RuleError>,
    ) -> std::result::Result<RExpr, RuleError> {
        self.height = 0;
        let e = f(self)?;
        *h = (*h).max(self.height) + 1;
        self.height = *h;
        self.tallest = self.tallest.max(*h);
        if *h > MAX_CHAIN {
            return self.err("the expression has too many operators in a row");
        }
        Ok(e)
    }
    fn or(&mut self) -> std::result::Result<RExpr, RuleError> {
        let mut e = self.and()?;
        let mut h = self.height;
        while self.eat("%")
            || self.is_word("OR") && {
                self.i += 1;
                true
            }
        {
            e = RExpr::Bin(Op::Or, Box::new(e), Box::new(self.right(&mut h, Self::and)?));
        }
        Ok(e)
    }
    fn and(&mut self) -> std::result::Result<RExpr, RuleError> {
        let mut e = self.not()?;
        let mut h = self.height;
        while self.eat("&")
            || self.is_word("AND") && {
                self.i += 1;
                true
            }
        {
            e = RExpr::Bin(Op::And, Box::new(e), Box::new(self.right(&mut h, Self::not)?));
        }
        Ok(e)
    }
    fn not(&mut self) -> std::result::Result<RExpr, RuleError> {
        if self.eat("~")
            || self.is_word("NOT") && {
                self.i += 1;
                true
            }
        {
            return Ok(RExpr::Not(Box::new(self.nested(Self::not)?)));
        }
        self.cmp()
    }
    fn cmp(&mut self) -> std::result::Result<RExpr, RuleError> {
        let e = self.concat()?;
        let mut h = self.height;
        let Some(Tok::Sym(s)) = self.peek() else { return Ok(e) };
        let Some(op) = COMPARISONS.into_iter().find(|op| op.symbol() == *s) else { return Ok(e) };
        self.i += 1;
        Ok(RExpr::Bin(op, Box::new(e), Box::new(self.right(&mut h, Self::concat)?)))
    }
    fn concat(&mut self) -> std::result::Result<RExpr, RuleError> {
        let mut e = self.add()?;
        let mut h = self.height;
        while self.eat("|") {
            e = RExpr::Bin(Op::Concat, Box::new(e), Box::new(self.right(&mut h, Self::add)?));
        }
        Ok(e)
    }
    fn add(&mut self) -> std::result::Result<RExpr, RuleError> {
        let mut e = self.mul()?;
        let mut h = self.height;
        loop {
            let op = if self.eat("+") {
                Op::Add
            } else if self.eat("-") {
                Op::Sub
            } else {
                return Ok(e);
            };
            e = RExpr::Bin(op, Box::new(e), Box::new(self.right(&mut h, Self::mul)?));
        }
    }
    fn mul(&mut self) -> std::result::Result<RExpr, RuleError> {
        let mut e = self.pow()?;
        let mut h = self.height;
        loop {
            let op = if self.eat("*") {
                Op::Mul
            } else if self.eat("/") {
                Op::Div
            } else if self.eat("\\") {
                Op::SafeDiv
            } else {
                return Ok(e);
            };
            e = RExpr::Bin(op, Box::new(e), Box::new(self.right(&mut h, Self::pow)?));
        }
    }
    fn pow(&mut self) -> std::result::Result<RExpr, RuleError> {
        // (To the left, as on the reference server: 2^3^2 is 64.)
        let mut e = self.unary()?;
        let mut h = self.height;
        while self.eat("^") {
            let r = self.right(&mut h, Self::unary)?;
            e = RExpr::Bin(Op::Pow, Box::new(e), Box::new(r));
        }
        Ok(e)
    }
    fn unary(&mut self) -> std::result::Result<RExpr, RuleError> {
        if self.eat("-") {
            return Ok(RExpr::Neg(Box::new(self.nested(Self::unary)?)));
        }
        if self.eat("+") {
            return self.nested(Self::unary);
        }
        self.primary()
    }
    fn primary(&mut self) -> std::result::Result<RExpr, RuleError> {
        match self.peek().cloned() {
            Some(Tok::Num(n)) => {
                self.i += 1;
                Ok(RExpr::Num(n))
            }
            Some(Tok::Str(s)) => {
                self.i += 1;
                Ok(RExpr::Str(s))
            }
            Some(Tok::Bang(d)) => {
                self.i += 1;
                Ok(RExpr::DimElem(d))
            }
            Some(Tok::Sym("[")) => Ok(RExpr::Cell(self.elem_list(false)?)),
            Some(Tok::Sym("(")) => {
                self.i += 1;
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Some(Tok::Ident(w)) => {
                self.i += 1;
                let up = w.to_ascii_uppercase();
                if !self.is_sym("(") {
                    return match up.as_str() {
                        "STET" => Ok(RExpr::Stet),
                        "CONTINUE" => Ok(RExpr::Continue),
                        // Takes no arguments; the reference server accepts it bare.
                        "ISLEAF" | "UNDEF" => Ok(RExpr::Call(up, Vec::new())),
                        _ => self.err(format!("unknown name '{w}'")),
                    };
                }
                self.i += 1;
                let mut args = Vec::new();
                if !self.eat(")") {
                    loop {
                        args.push(self.expr()?);
                        if self.eat(")") {
                            break;
                        }
                        self.expect(",")?;
                    }
                }
                Ok(match up.as_str() {
                    "STET" => RExpr::Stet,
                    "CONTINUE" => RExpr::Continue,
                    _ => RExpr::Call(up, args),
                })
            }
            _ => self.err("syntax error: expected a value"),
        }
    }
}

/// Bytes that end an unquoted `!Dimension` name that is not one of the
/// cube's dimensions as written (see `dimension_named`).
/// (So does the word `AND` or `OR`, see `operator_word`.)
const BANG_END: &[u8] = b",)];\r\n+-*/<>=&|@'\"\\#%^~!([";

/// Parses a rule file by itself, the cube's dimensions not known: a
/// `!name` ends at the first operator.
pub fn parse(src: &str) -> std::result::Result<Vec<Statement>, RuleError> {
    parse_measured(src, &[]).map(|(statements, _)| statements)
}

/// The statements of the rules of a cube with these dimensions, and the most operators it stacks on one
/// operand (how deep its deepest expression is, see `MAX_CHAIN`).
pub fn parse_measured(src: &str, dims: &[String]) -> std::result::Result<(Vec<Statement>, usize), RuleError> {
    let t = lex(&source(src), dims)?;
    let mut p = P { t, i: 0, depth: 0, height: 0, tallest: 0 };
    let statements = p.statements()?;
    Ok((statements, p.tallest))
}

/// A rules text as it is read: without a byte order mark, and with the
/// `FORMAT==100` header line rule files (.RUX) start with blanked, which
/// keeps the line numbering.
fn source(src: &str) -> std::borrow::Cow<'_, str> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    if src.starts_with("FORMAT==") {
        std::borrow::Cow::Owned(src.find('\n').map_or(String::new(), |i| src[i..].to_string()))
    } else {
        std::borrow::Cow::Borrowed(src)
    }
}

/// Whether two rules texts of a cube with these dimensions calculate the
/// same: the same tokens on the same lines up to `FEEDERS`, where
/// `statements` stops reading, so comments, spacing within a line and the
/// feeders may differ. (Lines count: compiled
/// statements carry them, and what is kept by the rules' identity, such as
/// the areas a statement was found dense over, names the statement by its
/// line in errors.) A text that does not lex is never the same as another:
/// its rules do not compile, and an edit to the feeders can be what broke it.
/// (Whether they declare `UNDEFVALS` is compared too: `declares_undefvals`
/// reads the text as written, a rule file's header line included.)
pub fn same_calculation(a: &str, b: &str, dims: &[String]) -> bool {
    let calculation = |src: &str| Some((lex(&source(src), dims).ok()?, declares_undefvals(src, dims)));
    matches!((calculation(a), calculation(b)), (Some(a), Some(b)) if a == b)
}

/// Whether the rules of a cube with these dimensions declare `UNDEFVALS`
/// (before `FEEDERS`).
pub fn declares_undefvals(src: &str, dims: &[String]) -> bool {
    let Ok(t) = lex(src, dims) else { return false };
    let mut at_start = true;
    for (_, tok) in &t {
        match tok {
            Tok::Ident(w) if at_start && w.eq_ignore_ascii_case("UNDEFVALS") => return true,
            Tok::Sym(";") => {
                at_start = true;
                continue;
            }
            _ => {}
        }
        at_start = false;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The feeders section is read but not kept: no token past `FEEDERS`
    /// (at the start of a statement) is held, and one that does not lex
    /// still fails the text.
    #[test]
    fn the_feeders_section_is_not_kept_as_tokens() {
        let feeders: String = (0..1000).map(|i| format!("['a{i}'] => ['b{i}'];\n")).collect();
        let text = format!("SKIPCHECK;\n['a'] = N: ['b'] * 2;\nFEEDERS;\n{feeders}");
        let t = lex(&text, &[]).unwrap();
        assert_eq!(t.len(), 14, "{:?}", t.last());
        assert_eq!(parse(&text).unwrap().len(), 1);
        // A word FEEDERS inside a statement is not the section.
        assert!(lex("['a'] = FEEDERS + 1;", &[]).unwrap().len() > 6);
        assert!(parse(&format!("{text}['x'] => 'unterminated")).is_err());
        assert!(parse(&format!("{text}['x'] => $;")).is_err());
    }

    #[test]
    fn a_statement_for_leaves_and_totals_is_two_parts() {
        let s = parse("['Rev'] = N: ['Units'] * 2; C: ['Units'] \\ 3;\n['Rev'] = C: 1;").unwrap();
        assert_eq!(s.len(), 3);
        assert_eq!((&s[0].qualifier, s[0].combined, s[0].line), (&Qualifier::Leaf, true, 1));
        assert_eq!((&s[1].qualifier, s[1].combined, s[1].line), (&Qualifier::Consolidated, true, 1));
        assert_eq!(s[0].area, s[1].area);
        assert_eq!((&s[2].qualifier, s[2].combined), (&Qualifier::Consolidated, false));
        // Only in this order, and only these two.
        assert!(parse("['Rev'] = C: 1; N: 2;").is_err());
        assert!(parse("['Rev'] = N: 1; S: 'x';").is_err());
        assert!(parse("['Rev'] = 1; C: 2;").is_err());
    }

    #[test]
    fn statements_qualifiers_and_feeders() {
        let s = parse(
            "SKIPCHECK;\n# comment\n['Rev'] = N: ['Units'] * ['Price'];\n['Region':'Tot', {'a','b'}] = C: 99;\n['Note'] = S: 'x' | !Region;\nFEEDERS;\n['Units'] => ['Rev'];",
        )
        .unwrap();
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].qualifier, Qualifier::Leaf);
        assert_eq!(s[0].line, 3);
        assert_eq!(s[1].area[0], ElemRef { dim: Some("Region".into()), hierarchy: None, elems: vec!["Tot".into()] });
        assert_eq!(s[1].area[1].elems, vec!["a", "b"]);
        assert!(matches!(s[2].expr, RExpr::Bin(Op::Concat, _, _)));
    }

    #[test]
    fn expressions() {
        let s = parse("[] = IF(['a'] > 0 & ~(1 = 2), STET, DB('C', !D, 'x') \\ 2 ^ 3);").unwrap();
        let RExpr::Call(f, args) = &s[0].expr else { panic!() };
        assert_eq!(f, "IF");
        assert_eq!(args[1], RExpr::Stet);
        assert!(parse("['a'] = N: ['b'] * ;").is_err());
        assert_eq!(parse("\n['a'] = N: ['b'] * ;").unwrap_err().line, 2);
    }

    #[test]
    fn rule_file_syntax() {
        // .RUX header, unquoted dimension qualifiers, spaced !names.
        let s = parse(
            "FORMAT==100
[Region:'Tot', 'v'] = N: DB('C', !Company Code, !Region) ;",
        )
        .unwrap();
        assert_eq!(s[0].area[0], ElemRef { dim: Some("Region".into()), hierarchy: None, elems: vec!["Tot".into()] });
        let RExpr::Call(_, args) = &s[0].expr else { panic!("{:?}", s[0].expr) };
        assert_eq!(args[1], RExpr::DimElem("Company Code".into()));
        assert_eq!(
            parse(
                "FORMAT==100

['a'] = N: ['b'] * ;"
            )
            .unwrap_err()
            .line,
            3
        );
    }

    /// What the rules calculate is read up to `FEEDERS`, token by token and
    /// line by line: comments, spacing within a line and the feeders do not
    /// count, a moved line, a changed literal or a text that does not lex do.
    #[test]
    fn the_same_calculation() {
        let a = "SKIPCHECK;\n['a'] = N: ['b'] * 2;\nFEEDERS;\n['b'] => ['a'];";
        for same in [
            "SKIPCHECK;\n['a']=N:['b']*2.0; # twice\nFEEDERS;\n['b'] => ['a'];",
            "SKIPCHECK;\n['a'] = N: ['b'] * 2;\nFEEDERS;\n['c'] => ['a'];\n# more",
            "SKIPCHECK;\n['a'] = N: ['b'] * 2;\nfeeders;",
            "\u{feff}SKIPCHECK;\n['a'] = N: ['b'] * 2;",
        ] {
            assert!(same_calculation(a, same, &[]), "{same:?}");
        }
        for other in [
            "SKIPCHECK;\n['a'] = N: ['b'] * 3;\nFEEDERS;\n['b'] => ['a'];",
            "SKIPCHECK;\n['A'] = N: ['b'] * 2;\nFEEDERS;\n['b'] => ['a'];",
            "SKIPCHECK;\n# moved\n['a'] = N: ['b'] * 2;\nFEEDERS;\n['b'] => ['a'];",
            "SKIPCHECK;\n['a'] = N: ['b'] * 2;\nFEEDERS;\n['b'] => ['a'] $;",
            "SKIPCHECK;\n['a'] = N: ['b'] * 2;\n['c'] = N: 1;",
        ] {
            assert!(!same_calculation(a, other, &[]), "{other:?}");
        }
        // (The header of a rule file is blanked as `parse` blanks it.)
        assert!(same_calculation("FORMAT==100\n['a'] = N: 1;", "\n['a'] = N: 1;", &[]));
        // (Which `declares_undefvals` does not do: the declaration after
        // the header is not seen, and these two do not calculate the same.)
        assert_ne!(declares_undefvals("FORMAT==100\nUNDEFVALS;", &[]), declares_undefvals("\nUNDEFVALS;", &[]));
        assert!(!same_calculation("FORMAT==100\nUNDEFVALS;\n['a'] = N: 1;", "\nUNDEFVALS;\n['a'] = N: 1;", &[]));
    }

    /// The names after a `!` in the expression of one text statement, of a
    /// cube with these dimensions.
    fn placeholders(expression: &str, dims: &[&str]) -> std::result::Result<Vec<String>, RuleError> {
        fn within(e: &RExpr, out: &mut Vec<String>) {
            match e {
                RExpr::DimElem(d) => out.push(d.clone()),
                RExpr::Neg(x) | RExpr::Not(x) => within(x, out),
                RExpr::Bin(_, a, b) => [a, b].into_iter().for_each(|x| within(x, out)),
                RExpr::Call(_, args) => args.iter().for_each(|x| within(x, out)),
                _ => {}
            }
        }
        let dims: Vec<String> = dims.iter().map(|d| d.to_string()).collect();
        let (statements, _) = parse_measured(&format!("['s'] = S: {expression};"), &dims)?;
        let mut out = Vec::new();
        statements.iter().for_each(|s| within(&s.expr, &mut out));
        Ok(out)
    }

    /// A placeholder may start with a brace and hold them, whatever the
    /// cube's dimensions are; what ends a name ends it there too.
    #[test]
    fn a_placeholder_may_hold_braces() {
        for (written, names) in [
            ("!}Groups", &["}Groups"][..]),
            ("! }Groups", &["}Groups"]),
            ("!\n}Groups", &["}Groups"]),
            ("!}Groups  ", &["}Groups"]),
            ("!}Groups\r\n| 'x'", &["}Groups"]),
            ("!}Groups|'/'|!}Clients", &["}Groups", "}Clients"]),
            ("(!}Groups)", &["}Groups"]),
            ("DB('C', !}Clients,!}Groups , 'x')", &["}Clients", "}Groups"]),
            ("IF(!}Groups@='G1' & 'G2'@<>!}Groups & 1 = 1, 'a', !A)", &["}Groups", "}Groups", "A"]),
            ("!}ElementAttributes_A", &["}ElementAttributes_A"]),
            ("!{A", &["{A"]),
            ("!}}A", &["}}A"]),
            ("!A}B|!A{B|!A}", &["A}B", "A{B", "A}"]),
            ("!}9 b.c_d", &["}9 b.c_d"]),
        ] {
            assert_eq!(placeholders(written, &[]).unwrap(), names, "{written:?}");
            assert_eq!(placeholders(written, &["A", "}Groups"]).unwrap(), names, "{written:?}");
        }
        // The statement after it is on its own line still.
        let s = parse("['s'] = S: !\n}Groups;\n['s'] = S: 'x';").unwrap();
        assert_eq!((s[0].line, s[1].line), (1, 3));
        assert_eq!(parse("['s'] = S: !}Groups\n;\n['s'] = S: !}Groups 'x';").unwrap_err().line, 3);
        // (A set is of names in quotes.)
        assert!(parse("['s', {!A}] = S: 'x';").is_err());
    }

    /// Any name can be written in quotes, its characters not looked at.
    #[test]
    fn a_placeholder_may_be_in_quotes() {
        for (written, name) in [
            ("!'}Groups' | 'x'", "}Groups"),
            ("! 'Company Code'", "Company Code"),
            ("!'R&D (old), 2'", "R&D (old), 2"),
            ("!'A:By-Region'", "A:By-Region"),
            ("!'it''s'", "it's"),
        ] {
            assert_eq!(placeholders(written, &[]).unwrap(), [name], "{written}");
        }
        assert!(placeholders("!'A'x", &[]).is_err());
        assert!(placeholders("!'A", &[]).unwrap_err().message.contains("unterminated"));
    }

    /// Characters that are operators elsewhere are part of a name that is
    /// one of the cube's dimensions; of any other they are the operators
    /// they were, so what a rule without such a dimension says is as before.
    #[test]
    fn a_placeholder_is_the_dimension_it_names() {
        let dims = &["A", "A-B", "A}B", "A C", "R&D", "x+y=z", "k[1]", "P"][..];
        for (written, names) in [
            ("!A", &["A"][..]),
            ("!A-B", &["A-B"]),
            ("!a - b | 'x'", &["a - b"]),
            ("!A}B|!A-B|!A C|!A", &["A}B", "A-B", "A C", "A"]),
            ("!A\nC", &["A C"]),
            ("!R&D @= 'x'", &["R&D"]),
            ("TRIM(!x+y=z)", &["x+y=z"]),
            ("TRIM(!k[1])", &["k[1]"]),
            ("!A-B:Alt", &["A-B:Alt"]),
            ("!A:Alt|!P", &["A:Alt", "P"]),
            ("!A : My Alt", &["A : My Alt"]),
            ("IF('x' @= !A & 'y' @= !P, 'a', 'b')", &["A", "P"]),
            ("IF('x' @= !A:Alt & 1 = 1, 'a', 'b')", &["A:Alt"]),
        ] {
            assert_eq!(placeholders(written, dims).unwrap(), names, "{written:?}");
        }
        assert!(placeholders("!A-Q", dims).is_err());
        assert!(placeholders("!A-B", &["A"]).is_err());
        for as_before in
            ["IF('x' @= !A & 1 = 1, 'a', 'b')", "TRIM(!A-1)", "TRIM(!A = 2)", "TRIM(!A)", "!A # no\n | 'x'"]
        {
            assert_eq!(placeholders(as_before, &["A", "A-B"]), placeholders(as_before, &[]), "{as_before}");
        }
        // The lines of a name count.
        let dims = ["A C".to_string()];
        let (s, _) = parse_measured("['s'] = S: !A\nC\n;\n['s'] = S: 'x';", &dims).unwrap();
        assert_eq!(s[1].line, 4);
        // What is read of the text beside its statements reads the names
        // the same way: a `#` in one starts no comment.
        let dims = ["A-1#x".to_string(), "A-1#y".to_string(), "A-$".to_string()];
        assert!(!same_calculation("['s'] = S: !A-1#x\n;", "['s'] = S: !A-1#y\n;", &dims));
        assert!(same_calculation("['s'] = S: !A-1#x;", "['s'] = S:  !A-1#x ; # more", &dims));
        assert!(declares_undefvals("UNDEFVALS; ['s'] = S: !A-$;", &dims));
    }

    /// A comment or an operator after a name without quotes is no part of
    /// it, nor of the hierarchy's: one read into that is of no hierarchy,
    /// which is no text everywhere and no error.
    #[test]
    fn a_placeholder_ends_at_a_comment_and_every_operator() {
        let dims = &["A", "P#1", "Share%", "Costs and Sales"][..];
        for (written, names) in [
            ("IF(!A:Alt # it's (one), of\n @= 'x', 'a', 'b')", &["A:Alt"][..]),
            ("!A # the element\n | 'x'", &["A"]),
            ("IF('x' @= !A:Alt % ISLEAF, 'a', 'b')", &["A:Alt"]),
            ("IF('x' @= !A % ISLEAF, 'a', 'b')", &["A"]),
            ("IF('x' @= !A:Alt OR ISLEAF, 'a', 'b')", &["A:Alt"]),
            ("IF('x' @= !A:My Alt and(ISLEAF), 'a', 'b')", &["A:My Alt"]),
            ("IF('x' @= !A or ISLEAF, 'a', 'b')", &["A"]),
            // (Only the words by themselves.)
            ("!A:Andes Order or_1 for|!A:And", &["A:Andes Order or_1 for", "A:And"]),
            ("!'A:Costs and Sales'", &["A:Costs and Sales"]),
            // One of the cube's dimensions is read whole.
            ("IF('x' @= !P#1 & 1 = 1, 'a', 'b')", &["P#1"]),
            ("IF('x' @= !Costs and Sales % ISLEAF, 'a', 'b')", &["Costs and Sales"]),
            ("IF('x' @= !Share% & ISLEAF, 'a', 'b')", &["Share%"]),
            ("IF('x' @= !Costs and Sales & ISLEAF, 'a', 'b')", &["Costs and Sales"]),
            ("!Costs and Sales:Alt|!P#1:Alt", &["Costs and Sales:Alt", "P#1:Alt"]),
        ] {
            assert_eq!(
                placeholders(written, dims).map_err(|e| e.message),
                Ok(names.iter().map(|n| n.to_string()).collect()),
                "{written:?}"
            );
        }
        for loud in ["!A:Alt ^ 2 ^", "!A:Alt ~ 'x'", "!A:Alt !A", "!A:Alt ['b']", "(!A:Alt (old))", "!A:Alt#1, 'x'"] {
            assert!(placeholders(loud, dims).is_err(), "{loud}");
        }
        // The operators are the ones they are elsewhere.
        let one = |text: &str| parse(&format!("['s'] = S: IF('x' @= {text}, 'a', 'b');")).unwrap().remove(0).expr;
        assert_eq!(one("!A:Alt % ISLEAF"), one("(!A:Alt) % ISLEAF"));
        assert_eq!(one("!A:Alt AND ISLEAF"), one("(!A:Alt) & ISLEAF"));
    }

    /// The feeders are looked over as they were: a brace ends a name there.
    #[test]
    fn a_brace_in_the_feeders_is_as_before() {
        for feeders in ["['a'] => DB('C', !}Groups, 'b');", "['a'] => {!A} # it's\n;", "['a'] => DB('C', !'A');"] {
            assert_eq!(parse(&format!("['a'] = N: 1;\nFEEDERS;\n{feeders}")).unwrap().len(), 1, "{feeders}");
        }
    }
}
