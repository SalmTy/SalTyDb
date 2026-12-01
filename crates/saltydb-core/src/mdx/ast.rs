//! MDX abstract syntax tree.

/// One part of a dotted identifier: `[North America]` (bracketed) or `Jan`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IdPart {
    pub name: String,
    pub bracketed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    Str(String),
    Null,
    /// Dotted identifier, e.g. `[Region].[Region].[North]`.
    Id(Vec<IdPart>),
    /// `(a, b, ...)` with two or more items.
    Tuple(Vec<Expr>),
    /// `{a, b, ...}`
    Set(Vec<Expr>),
    /// `Name(args)`
    Call {
        name: super::func::FnName,
        args: Vec<Expr>,
    },
    /// `target.Name` (args `None`) or `target.Name(args)`.
    Method {
        target: Box<Expr>,
        name: String,
        args: Option<Vec<Expr>>,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// `a : b`
    Range(Box<Expr>, Box<Expr>),
    Case {
        operand: Option<Box<Expr>>,
        whens: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    /// `x IS NULL`, `x IS EMPTY`, `a IS b`
    Is {
        expr: Box<Expr>,
        what: Box<Expr>,
    },
    /// `[cube].(member, ...)`: a cell value of another (or the same) cube.
    /// Dimensions the tuple leaves out take the current member of the same
    /// dimension in the query context, else their default member (the reference server).
    /// `[database].[cube].(member, ...)` reads a cube of another database
    /// of the server (a SalTyDB extension).
    CubeTuple {
        database: Option<String>,
        cube: String,
        items: Vec<Expr>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Xor,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WithItem {
    Member { path: Vec<IdPart>, expr: Expr, solve_order: i64, format_string: Option<String> },
    Set { name: String, expr: Expr },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Axis {
    pub ordinal: usize,
    pub non_empty: bool,
    /// `TM1IGNORE_BADTUPLES`: tuples naming members that do not exist are
    /// left out instead of failing the query.
    pub ignore_bad_tuples: bool,
    pub set: Expr,
    /// `DIMENSION PROPERTIES` (attribute references; `MEMBER_NAME` and
    /// other intrinsic properties are kept too).
    pub properties: Option<Vec<Vec<IdPart>>>,
}

/// `FROM [cube]` or, as a SalTyDB extension, `FROM [database].[cube]`.
#[derive(Debug, Clone, PartialEq)]
pub struct CubeRef {
    pub database: Option<String>,
    pub cube: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub with: Vec<WithItem>,
    pub axes: Vec<Axis>,
    pub cube: CubeRef,
    pub slicer: Option<Expr>,
    pub slicer_properties: Option<Vec<Vec<IdPart>>>,
    /// `CELL PROPERTIES`: the cell properties the query asks for, in upper
    /// case (they become the cellset's default cell properties).
    pub cell_properties: Option<Vec<String>>,
}
