//! Which processes a run of a process may come to, as far as its text tells:
//! for whoever may run it to be known to change security by it.

use std::collections::{HashMap, HashSet};

use saltydb_core::name::NameKey;
use saltydb_core::ti::{Chore, Process};
use saltydb_core::Model;

use crate::functions::{spec, Builtin};
use crate::parse::{self, Binding, Cond, Expr, Program, Stmt, IMPLICIT};

/// The processes and chores of a model that change security for whoever runs
/// them, or may: those with `HasSecurityAccess`, and those that call one,
/// through others too. A process called by a name that its text does not give
/// (a parameter, a cell, a text put together from them) may be any, so one
/// that calls so may, where the model has one with `HasSecurityAccess` at all.
/// What a program it starts does is not known here.
pub struct SecurityRuns<'m> {
    model: &'m Model,
    /// Whether any process has `HasSecurityAccess`: without one nothing is
    /// looked at.
    any: bool,
    known: HashMap<NameKey, bool>,
}

impl<'m> SecurityRuns<'m> {
    pub fn of(model: &'m Model) -> SecurityRuns<'m> {
        SecurityRuns { model, any: model.processes().any(|p| p.has_security_access), known: HashMap::new() }
    }

    pub fn chore(&mut self, chore: &Chore) -> bool {
        self.any && chore.tasks.iter().any(|t| self.process(&t.process))
    }

    /// (Worked out of each process once.)
    pub fn process(&mut self, name: &str) -> bool {
        if !self.any {
            return false;
        }
        let key = NameKey::new(name);
        if let Some(known) = self.known.get(&key) {
            return *known;
        }
        let model = self.model;
        let (mut seen, mut next) = (HashSet::from([key.clone()]), vec![name.to_string()]);
        let mut changes = false;
        while let Some(name) = next.pop() {
            let known = self.known.get(&NameKey::new(&name)).copied();
            let Ok(process) = model.process(&name) else { continue };
            changes = known == Some(true) || process.has_security_access;
            if !changes && known.is_none() {
                match called(process) {
                    Some(names) => next.extend(names.into_iter().filter(|n| seen.insert(NameKey::new(n)))),
                    None => changes = true,
                }
            }
            if changes {
                break;
            }
        }
        match changes {
            true => drop(self.known.insert(key, true)),
            // (Nor does any it comes to.)
            false => self.known.extend(seen.into_iter().map(|n| (n, false))),
        }
        changes
    }
}

/// The names of the processes a process calls. `None`: it calls one by a name
/// its text does not give. (One that does not compile runs nothing.)
fn called(process: &Process) -> Option<Vec<String>> {
    // (Few call any: the others are not compiled for it.)
    let calls = |text: &str| {
        let text = text.as_bytes();
        ["ExecuteProcess", "RunProcess"]
            .iter()
            .any(|f| text.windows(f.len()).any(|at| at.eq_ignore_ascii_case(f.as_bytes())))
    };
    if !parse::Procedure::ALL.iter().any(|p| calls(p.source(process))) {
        return Some(Vec::new());
    }
    let Ok(program) = parse::compile(process) else { return Some(Vec::new()) };
    let mut found = Found { program: &program, names: Vec::new(), texts: HashMap::new() };
    program.procedures.iter().for_each(|p| found.assigned(p));
    let mut all = Some(Vec::new());
    for p in &program.procedures {
        found.statements(p);
    }
    for name in std::mem::take(&mut found.names) {
        match (all.as_mut(), found.text(name)) {
            (Some(all), Some(texts)) => all.extend(texts),
            _ => all = None,
        }
    }
    all
}

/// What is found of the calls in a program.
struct Found<'p> {
    program: &'p Program,
    /// The names called, as they are written.
    names: Vec<&'p Expr>,
    /// Of each variable that is assigned, the texts it is given; none where
    /// one of them is not a text written there.
    texts: HashMap<usize, Option<Vec<String>>>,
}

impl<'p> Found<'p> {
    fn assigned(&mut self, list: &'p [Stmt]) {
        for s in list {
            match s {
                Stmt::Assign { var, expr, .. } => {
                    let texts = self.texts.entry(*var).or_insert_with(|| Some(Vec::new()));
                    match (texts.as_mut(), written(expr)) {
                        (Some(texts), Some(text)) => texts.push(text),
                        _ => *texts = None,
                    }
                }
                Stmt::If { arms, otherwise, .. } => {
                    arms.iter().for_each(|(_, body)| self.assigned(body));
                    self.assigned(otherwise);
                }
                Stmt::While { body, .. } => self.assigned(body),
                Stmt::Call { .. } | Stmt::Break { .. } => {}
            }
        }
    }

    /// The texts an expression may give. A variable's, where it is the
    /// process's own (not a parameter, a field of the source, or one that
    /// other processes write) and given nothing else.
    fn text(&self, e: &Expr) -> Option<Vec<String>> {
        let Expr::Var(var) = e else { return written(e).map(|t| vec![t]) };
        let symbol = self.program.symbols.get(*var)?;
        let own =
            symbol.binding == Binding::Local && !IMPLICIT.iter().any(|(n, _)| n.eq_ignore_ascii_case(&symbol.name));
        self.texts.get(var).filter(|_| own)?.clone()
    }

    fn statements(&mut self, list: &'p [Stmt]) {
        for s in list {
            match s {
                Stmt::Assign { expr, .. } => self.expression(expr),
                Stmt::Call { func, args, .. } => self.call(*func, args),
                Stmt::If { arms, otherwise, .. } => {
                    for (cond, body) in arms {
                        self.condition(cond);
                        self.statements(body);
                    }
                    self.statements(otherwise);
                }
                Stmt::While { cond, body, .. } => {
                    self.condition(cond);
                    self.statements(body);
                }
                Stmt::Break { .. } => {}
            }
        }
    }

    fn call(&mut self, func: crate::functions::Func, args: &'p [Expr]) {
        if matches!(spec(func).op, Builtin::ExecuteProcess | Builtin::RunProcess | Builtin::AsyncExecuteProcess) {
            self.names.extend(args.first());
        }
        args.iter().for_each(|a| self.expression(a));
    }

    fn expression(&mut self, e: &'p Expr) {
        match e {
            Expr::Num(_) | Expr::Str(_) | Expr::Var(_) => {}
            Expr::Neg(a) => self.expression(a),
            Expr::Bin(_, a, b) | Expr::Concat(a, b) => {
                self.expression(a);
                self.expression(b);
            }
            Expr::Call(func, args) => self.call(*func, args),
            Expr::If(cond, a, b) => {
                self.condition(cond);
                self.expression(a);
                self.expression(b);
            }
        }
    }

    fn condition(&mut self, c: &'p Cond) {
        match c {
            Cond::Num(_, a, b) | Cond::Str(_, a, b) => {
                self.expression(a);
                self.expression(b);
            }
            Cond::And(a, b) | Cond::Or(a, b) => {
                self.condition(a);
                self.condition(b);
            }
            Cond::Not(a) => self.condition(a),
            Cond::Value(e) => self.expression(e),
        }
    }
}

/// The text an expression is, where it is written there whole.
fn written(e: &Expr) -> Option<String> {
    match e {
        Expr::Str(text) => Some(text.clone()),
        Expr::Concat(a, b) => Some(written(a)? + &written(b)?),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a prolog calls: the names, or `?` where the text gives none.
    fn calls(prolog: &str) -> String {
        let mut p = Process::new("p");
        p.prolog = prolog.into();
        p.parameters = vec![saltydb_core::ti::Parameter {
            name: "pName".into(),
            prompt: String::new(),
            value: saltydb_core::ti::ParamValue::Text("x".into()),
            kind: saltydb_core::ti::VarKind::String,
        }];
        assert!(parse::compile(&p).is_ok(), "{prolog}: {:?}", parse::compile(&p).err());
        called(&p).map_or("?".into(), |names| names.join(","))
    }

    #[test]
    fn the_processes_called_are_found_wherever_the_call_stands() {
        for (prolog, names) in [
            ("nX = 1;", ""),
            ("# ExecuteProcess('b');\nnX = 1;", ""),
            ("ExecuteProcess('b');", "b"),
            ("executeprocess('b', 'pA', 1);", "b"),
            ("nR = RunProcess('b');", "b"),
            ("sId = NumberToString(AsyncExecuteProcess('b'));", "b"),
            ("nR = 1 + -ExecuteProcess('b') * 2;", "b"),
            ("IF(1 = 1); IF(2 = 2); ELSE; ExecuteProcess('b'); ENDIF; ENDIF;", "b"),
            ("IF(ExecuteProcess('b') = 0 & 1 = 1); ENDIF;", "b"),
            ("IF(1 = 2); ELSEIF(ExecuteProcess('b') = 0); ENDIF;", "b"),
            ("nI = 1; WHILE(nI < 2); ExecuteProcess('b'); nI = nI + 1; END;", "b"),
            ("nR = IF(ExecuteProcess('b') = 0, ExecuteProcess('c'), ExecuteProcess('d'));", "b,c,d"),
            ("ExecuteProcess('b' | 'c');", "bc"),
            ("sP = 'b'; ExecuteProcess(sP);", "b"),
            ("sP = 'b'; IF(1 = 1); sP = 'c'; ENDIF; ExecuteProcess(sP);", "b,c"),
            ("ExecuteProcess(pName);", "?"),
            ("ExecuteProcess('b' | pName);", "?"),
            ("sP = pName; ExecuteProcess(sP);", "?"),
            ("sP = 'b'; ExecuteProcess(sP); sP = Trim(pName);", "?"),
            ("pName = 'b'; ExecuteProcess(pName);", "?"),
            ("StringGlobalVariable('sP'); sP = 'b'; ExecuteProcess(sP);", "?"),
            ("DatasourceQuery = 'b'; ExecuteProcess(DatasourceQuery);", "?"),
            ("ExecuteProcess('b'); ExecuteProcess(pName);", "?"),
        ] {
            assert_eq!(calls(prolog), names, "{prolog}");
        }
    }

    /// Every procedure is looked at, and one that does not compile runs none.
    #[test]
    fn calls_of_every_procedure_count() {
        for at in 0..4 {
            let mut p = Process::new("p");
            *[&mut p.prolog, &mut p.metadata, &mut p.data, &mut p.epilog][at] = "ExecuteProcess('b');".into();
            assert_eq!(called(&p), Some(vec!["b".to_string()]), "{at}");
        }
        let mut p = Process::new("p");
        p.prolog = "ExecuteProcess('b'); IF(;".into();
        assert_eq!(called(&p), Some(vec![]));
    }
}
