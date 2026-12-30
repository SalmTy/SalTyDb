//! What a rules text names, told from the text alone: the cubes and
//! dimensions it reads, the clock, and every name it has looked up. The same
//! for as long as the text stands, whatever the model: what a cube's rules
//! lead to (`deps`) and whether compiled rules still hold
//! (`CubeRules::compiled`) go by it, and need no rules compiled first.
//!
//! It names no less than the compiled rules read. (More where they do not
//! compile, or leave out what is in a reference to a cube that is not there.)

use super::compile::{per_hierarchy, Func};
use super::*;

/// See the module's text.
#[derive(Debug, Default)]
pub(super) struct Facts {
    /// The cubes named by `DB` and its kin, each once.
    pub(super) cubes: Vec<String>,
    /// A cube's name is worked out: any may be read.
    pub(super) any_cube: bool,
    /// The dimensions the functions of elements and attributes name.
    pub(super) dims: Vec<String>,
    /// A dimension's name is worked out.
    pub(super) any_dim: bool,
    /// A function of the clock is called.
    pub(super) clock: bool,
    /// The names that may be looked up as an element's, by `name_hash`, in
    /// order.
    asked: Vec<u64>,
}

impl Facts {
    /// Of the text of a cube with these dimensions; `None` for one that cannot be read as rules, which no model
    /// makes rules of.
    pub(super) fn of(text: &str, dims: &[String]) -> Option<Facts> {
        let (statements, tallest) = parser::parse_measured(text, dims).ok()?;
        let read = || {
            let mut facts = Facts::default();
            for s in &statements {
                facts.references(&s.area);
                facts.expr(&s.expr);
            }
            drop(statements);
            facts.settle();
            facts
        };
        // (As the text's compilation: a call per level of an expression.)
        Some(match tallest > compile::ROW_ON_THE_STACK {
            true => crate::on_new_stack(tallest * compile::STACK_PER_OPERATOR, read),
            false => read(),
        })
    }

    /// Whether the text may look the name up.
    pub(super) fn asks_for(&self, hash: u64) -> bool {
        self.asked.binary_search(&hash).is_ok()
    }

    fn settle(&mut self) {
        self.asked.sort_unstable();
        self.asked.dedup();
        self.asked.shrink_to_fit();
    }

    /// (`Hierarchy:Element` is an element's name in that hierarchy.)
    fn asked(&mut self, name: &str) {
        self.asked.push(crate::dimension::name_hash(name));
        if let Some((_, element)) = name.split_once(':') {
            self.asked.push(crate::dimension::name_hash(element));
        }
    }

    fn references(&mut self, refs: &[ElemRef]) {
        refs.iter().flat_map(|r| &r.elems).for_each(|e| self.asked(e));
    }

    fn cube(&mut self, name: Option<&RExpr>) {
        match name {
            Some(RExpr::Str(c)) => once(&mut self.cubes, c),
            Some(_) => self.any_cube = true,
            None => {}
        }
    }

    fn dimension(&mut self, name: Option<&RExpr>) {
        match name {
            // ('Dimension:Hierarchy' names the dimension before the colon.)
            Some(RExpr::Str(d)) => once(&mut self.dims, d.split(':').next().unwrap_or(d).trim()),
            _ => self.any_dim = true,
        }
    }

    fn expr(&mut self, e: &RExpr) {
        match e {
            RExpr::Num(_) | RExpr::Stet | RExpr::Continue => {}
            // (`!Dim:Hierarchy` is a function of the dimension.)
            RExpr::DimElem(d) => {
                if let Some((d, _)) = d.split_once(':') {
                    once(&mut self.dims, d.trim());
                }
            }
            RExpr::Str(s) => self.asked(s),
            RExpr::Cell(refs) => self.references(refs),
            RExpr::Neg(x) | RExpr::Not(x) => self.expr(x),
            RExpr::Bin(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            RExpr::Call(name, args) => {
                self.clock |= deps::CLOCK_FUNCTIONS.contains(&name.as_str());
                match name.as_str() {
                    "DB" => self.cube(args.first()),
                    // (flag, [dimension,] cube, elements...)
                    "CONSOLIDATEDCOUNTUNIQUE" => self.cube(args.get(2)),
                    "CONSOLIDATEDAVG" | "CONSOLIDATEDCOUNT" | "CONSOLIDATEDMIN" | "CONSOLIDATEDMAX" => {
                        self.cube(args.get(1))
                    }
                    "CONSOLIDATECHILDREN" => args.iter().for_each(|a| self.dimension(Some(a))),
                    name if per_hierarchy(name).is_some() => {
                        self.dimension(args.first());
                        // (A hierarchy worked out: the two are put together.)
                        self.any_dim |= !matches!(args.get(1), Some(RExpr::Str(_)));
                    }
                    name if Func::named(name).is_some_and(Func::names_a_dimension) => self.dimension(args.first()),
                    _ => {}
                }
                args.iter().for_each(|a| self.expr(a));
            }
        }
    }
}

/// Compiled rules as `CubeRules` keeps them.
#[derive(Debug)]
pub(super) struct Kept {
    /// `rules_structure` as they were asked for last.
    pub(super) key: u64,
    pub(super) told: Told,
    pub(super) compiled: Arc<std::result::Result<Compiled, RuleError>>,
}

/// What the compilation of rules was told by the model it was done on. While
/// it would be told the same, it makes the same of the text (errors too).
///
/// It asks for: the cubes named and their dimensions (`Cubes::shape`);
/// whether rules give an attribute (`AttributeRules::stamp`, and which
/// attributes the dimension has); and which element of which type a name
/// means, in the cube's own dimensions, those of the cubes named and those
/// named themselves (`Dimension::names`; an alias that rules give, in the
/// database's model: `Dimension::aliases_from`). Never for an edge, a weight, the
/// value of an attribute that is no alias, or a cell: rules ask for those as
/// they are evaluated, on the dimensions as they are then. (A text that cannot
/// be read asks for nothing: it gives the same error whatever the model.)
#[derive(Debug)]
pub(super) struct Told {
    shape: u64,
    attribute_rules: u64,
    /// The dimensions, and what each one's names meant (0: there was none),
    /// with where the aliases given by rules came from
    /// (`Dimension::aliases_from`).
    names: Box<[(NameKey, u64, u64)]>,
}

impl Told {
    pub(super) fn of(model: &Model, cube: &Cube, facts: Option<&Facts>) -> Told {
        let mut names: Vec<(NameKey, u64, u64)> = Vec::new();
        let mut add = |name: &str| {
            let key = NameKey::new(name);
            if !names.iter().any(|(k, ..)| *k == key) {
                let (meant, from) = model.dimensions.get(&key).map_or((0, 0), |d| (d.names(), d.aliases_from()));
                names.push((key, meant, from));
            }
        };
        cube.dimensions().iter().for_each(|d| add(d));
        for name in facts.iter().flat_map(|f| &f.cubes) {
            model.cube(name).ok().into_iter().flat_map(|c| c.dimensions()).for_each(|d| add(d));
        }
        facts.iter().flat_map(|f| &f.dims).for_each(|d| add(d));
        Told { shape: model.cubes.shape(), attribute_rules: model.attribute_rules.stamp(), names: names.into() }
    }

    /// Whether `model` tells the rules what it was told then: of names given
    /// since, none is one the text asks for.
    pub(super) fn hold(&self, model: &Model, facts: Option<&Facts>) -> bool {
        self.shape == model.cubes.shape()
            && self.attribute_rules == model.attribute_rules.stamp()
            && self.names.iter().all(|(key, then, from)| {
                let Some(d) = model.dimensions.get(key) else { return *then == 0 };
                let mut asked = false;
                let known = d.named_since(*then, |n| asked |= facts.is_some_and(|f| f.asks_for(n)));
                known && !asked && d.aliases_from() == *from
            })
    }
}

/// Adds a name to a list that has it once.
fn once(list: &mut Vec<String>, name: &str) {
    if !list.iter().any(|n| n == name) {
        list.push(name.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a text names, however it is written, and what it has worked out.
    #[test]
    fn a_text_names_what_its_rules_read() {
        let f = Facts::of(
            "['a', 'Q':'h:b'] = N: DB('Y', !Q, 'v') + DB('Y', 'q1', 'w');\n\
             ['c'] = N: CONSOLIDATEDCOUNTUNIQUE(0, 'Q', 'Z', 'QT') + ATTRN('Q:Alt', !Q, 'Rate');\n\
             ['d'] = C: CONSOLIDATECHILDREN('M') + ELEMENTLEVEL('P', '', !P);",
            &[],
        )
        .unwrap();
        assert_eq!(f.cubes, ["Y", "Z"]);
        assert_eq!(f.dims, ["Q", "M", "P"]);
        assert!(!f.any_cube && !f.any_dim && !f.clock);
        for name in ["a", "h:b", "B", "v", "Q1", "w", "c", "d", "QT", "rate"] {
            assert!(f.asks_for(crate::dimension::name_hash(name)), "{name}");
        }
        assert!(!f.asks_for(crate::dimension::name_hash("new")));
        let any = Facts::of("['a'] = N: DB('' | 'Y', !Q, 'v');\n['b'] = N: ATTRN(!M, !Q, 'x') + NOW();", &[]).unwrap();
        assert!(any.any_cube && any.any_dim && any.clock);
        assert!(Facts::of("['a'] = N: ELEMENTLEVEL('P', 'x' | 'y', !P);", &[]).unwrap().any_dim);
        assert!(Facts::of("['a'] = = 1;", &[]).is_none());
        // (A name after a `!` is read as one of the cube's dimensions.)
        let dims = ["Q-1".to_string()];
        let own = Facts::of("['a'] = S: !Q-1:Alt | !Q-1;", &dims).unwrap();
        assert_eq!((own.dims, own.any_dim), (vec!["Q-1".to_string()], false));
        assert!(Facts::of("['a'] = S: !Q-1:Alt | !Q-1;", &[]).is_none_or(|f| f.dims != ["Q-1"]));
    }
}
