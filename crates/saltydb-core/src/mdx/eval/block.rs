//! A calculated member's expression as a program over cells read in
//! blocks, and its evaluation.

use super::*;

/// A calculated member's expression over cells of elements (see
/// `Evaluator::block_program`).
pub(super) enum BlockExpr {
    Const(V),
    /// The value of the cell's n-th leaf.
    Leaf(usize),
    Neg(Box<BlockExpr>),
    Not(Box<BlockExpr>),
    /// (With whether texts compared are told apart by case.)
    Binary(BinOp, bool, Box<BlockExpr>, Box<BlockExpr>),
    Iif(Box<BlockExpr>, Box<BlockExpr>, Box<BlockExpr>),
    /// A function of its arguments' values alone (`functions::of_values`).
    OfValues(Func, Vec<BlockExpr>),
    /// Another calculated member's value (a zero is an empty cell).
    Calc(Box<BlockExpr>),
}

/// Calculated members followed into each other at most this deep by a
/// block program.
pub(super) const BLOCK_PROGRAM_DEPTH: usize = 8;

/// A block program's value for one cell, given the values of its leaves:
/// what the interpreter gives for the same expression (`Evaluator::eval`,
/// `Evaluator::binary`), reading no leaf the interpreter does not read: one
/// whose cell is hidden from the user leaves the formula without a value.
pub(super) fn run_block(e: &BlockExpr, leaf: &dyn Fn(usize) -> V) -> V {
    match e {
        BlockExpr::Const(v) => v.clone(),
        BlockExpr::Leaf(i) => leaf(*i),
        BlockExpr::Neg(x) => negated(&run_block(x, leaf)),
        BlockExpr::Not(x) => V::Bool(!Evaluator::truthy(&run_block(x, leaf))),
        BlockExpr::Iif(c, a, b) => {
            if Evaluator::truthy(&run_block(c, leaf)) {
                run_block(a, leaf)
            } else {
                run_block(b, leaf)
            }
        }
        BlockExpr::OfValues(Func::Coalesceempty, args) => {
            // (Up to the first that is not empty. A cell without text is
            // empty, also one an `IIF` chose; a text of none is a text.)
            for a in args {
                let mut a = a;
                while let BlockExpr::Iif(c, x, y) = a {
                    a = if Evaluator::truthy(&run_block(c, leaf)) { x } else { y };
                }
                let v = run_block(a, leaf);
                let cell = matches!(a, BlockExpr::Leaf(_) | BlockExpr::Calc(_));
                if !(matches!(v, V::Empty) || cell && Evaluator::is_empty(&v)) {
                    return v;
                }
            }
            V::Empty
        }
        BlockExpr::OfValues(func, args) => {
            // (One or two arguments, as a rule: no list is made for them.)
            match args.as_slice() {
                [a] => functions::of_values(*func, &[run_block(a, leaf)]),
                [a, b] => functions::of_values(*func, &[run_block(a, leaf), run_block(b, leaf)]),
                args => functions::of_values(*func, &args.iter().map(|a| run_block(a, leaf)).collect::<Vec<_>>()),
            }
        }
        BlockExpr::Calc(x) => match run_block(x, leaf) {
            V::Num(0.0) => V::Empty,
            v => v,
        },
        BlockExpr::Binary(BinOp::And, _, l, r) => {
            V::Bool(Evaluator::truthy(&run_block(l, leaf)) && Evaluator::truthy(&run_block(r, leaf)))
        }
        BlockExpr::Binary(BinOp::Or, _, l, r) => {
            V::Bool(Evaluator::truthy(&run_block(l, leaf)) || Evaluator::truthy(&run_block(r, leaf)))
        }
        BlockExpr::Binary(op, exact, l, r) => scalar_binary(*op, *exact, &run_block(l, leaf), &run_block(r, leaf)),
    }
}

/// A value with a minus sign before it: of a text, as of any arithmetic
/// with one, nothing.
pub(super) fn negated(v: &V) -> V {
    match v {
        V::Empty | V::Str(_) => V::Empty,
        v => V::Num(-Evaluator::num(v)),
    }
}

/// A binary operator over two values of cells (not sets), both worked out
/// already. `exact`: texts compared are told apart by case.
pub(super) fn scalar_binary(op: BinOp, exact: bool, l: &V, r: &V) -> V {
    match op {
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Pow => arith(op, l, r),
        BinOp::And => V::Bool(Evaluator::truthy(l) && Evaluator::truthy(r)),
        BinOp::Or => V::Bool(Evaluator::truthy(l) || Evaluator::truthy(r)),
        BinOp::Xor => V::Bool(Evaluator::truthy(l) ^ Evaluator::truthy(r)),
        BinOp::Concat => V::Str(Evaluator::text(l) + &Evaluator::text(r)),
        _ => {
            // The reference server: a number never compares with a string
            // (every operator yields false), e.g. a numeric cell `<> ''`.
            if matches!((l, r), (V::Num(_), V::Str(_)) | (V::Str(_), V::Num(_))) {
                return V::Bool(false);
            }
            let o = compare(l, r, exact);
            use std::cmp::Ordering::*;
            V::Bool(match op {
                BinOp::Eq => o == Some(Equal),
                BinOp::Ne => o != Some(Equal),
                BinOp::Lt => o == Some(Less),
                BinOp::Le => matches!(o, Some(Less | Equal)),
                BinOp::Gt => o == Some(Greater),
                _ => matches!(o, Some(Greater | Equal)),
            })
        }
    }
}

pub(super) fn arith(op: BinOp, a: &V, b: &V) -> V {
    // A cell that led back to itself is no number and no text to add to:
    // what is computed from it is nothing (the reference server).
    if [a, b].iter().any(|v| matches!(v, V::Str(s) if s == RECURSION)) {
        return V::Empty;
    }
    // Text and text are put together; there is nothing else to compute
    // with text.
    match (op, a, b) {
        (BinOp::Add, V::Str(a), V::Str(b)) => return V::Str(format!("{a}{b}")),
        (_, V::Str(_), _) | (_, _, V::Str(_)) => return V::Empty,
        _ => {}
    }
    if matches!(a, V::Empty) && matches!(b, V::Empty) {
        return V::Empty;
    }
    let (x, y) = (Evaluator::num(a), Evaluator::num(b));
    match op {
        BinOp::Add => V::Num(x + y),
        BinOp::Sub => V::Num(x - y),
        BinOp::Mul => V::Num(x * y),
        BinOp::Div => {
            if y == 0.0 {
                V::Empty
            } else {
                V::Num(x / y)
            }
        }
        BinOp::Pow => V::Num(x.powf(y)),
        _ => V::Empty,
    }
}
