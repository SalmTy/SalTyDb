//! What tuples are ranked by (`Order`, `TopCount`, `TopSum`, `Rank`, ...):
//! numbers by number, texts as texts.

use super::*;
use std::cmp::Ordering;

/// The order of two values in a sort: of numbers alone, or of texts alone
/// (an empty value stands with either, as 0 or as no text). Both kinds in
/// one sort: see `one_kind`.
pub(super) fn sort_order(a: &V, b: &V) -> Ordering {
    // (No number is NaN's equal: a sort needs one order of them all.)
    compare(a, b, false).unwrap_or_else(|| Evaluator::num(a).total_cmp(&Evaluator::num(b)))
}

/// Whether values of a sort are texts and numbers.
pub(super) fn both_kinds<'v>(values: impl Iterator<Item = &'v V>) -> bool {
    let (mut text, mut number) = (false, false);
    for v in values {
        match v {
            V::Empty => {}
            V::Str(_) => text = true,
            _ => number = true,
        }
        if text && number {
            return true;
        }
    }
    false
}

/// The values of a sort made one kind where they are texts and numbers:
/// each its place in the order of them all (see `Keys::into_keys`). (A
/// number was compared with a text as text and with a number as a number,
/// which puts 9 before 10, 10 before "5" and "5" before 9: no order, and
/// a sort that is given none may panic.)
pub(super) fn one_kind(values: Vec<V>) -> Vec<V> {
    if !both_kinds(values.iter()) {
        return values;
    }
    let mut keys = Keys::with_capacity(values.len());
    values.into_iter().for_each(|v| keys.push(v));
    keys.into_keys().into_iter().map(V::Num).collect()
}

/// The values tuples are ranked by, gathered one by one: numbers in a list
/// of their own as long as there is no text among them.
pub(super) struct Keys {
    /// Each value as a number; a text is none, and stands here as 0.
    numbers: Vec<f64>,
    /// Which of them are empty.
    empty: Vec<u32>,
    texts: Vec<(u32, String)>,
}

impl Keys {
    pub(super) fn with_capacity(n: usize) -> Keys {
        Keys { numbers: Vec::with_capacity(n), empty: Vec::new(), texts: Vec::new() }
    }

    pub(super) fn push(&mut self, v: V) {
        let at = self.numbers.len() as u32;
        self.numbers.push(match v {
            V::Str(s) => {
                self.texts.push((at, s));
                0.0
            }
            V::Empty => {
                self.empty.push(at);
                0.0
            }
            v => Evaluator::num(&v),
        });
    }

    /// What each value counts for in a total.
    pub(super) fn amounts(&self) -> &[f64] {
        &self.numbers
    }

    pub(super) fn has_text(&self) -> bool {
        !self.texts.is_empty()
    }

    /// Numbers that stand in the order of the values: the values
    /// themselves, or where there is a text among them each one's place:
    /// texts first, in the order `Order` gives them (an empty value is no
    /// text there), then the numbers. Equal values have equal ones.
    pub(super) fn into_keys(self) -> Vec<f64> {
        if self.texts.is_empty() {
            return self.numbers;
        }
        let mut text: Vec<Option<&str>> = vec![None; self.numbers.len()];
        self.empty.iter().for_each(|i| text[*i as usize] = Some(""));
        self.texts.iter().for_each(|(i, s)| text[*i as usize] = Some(s));
        let order = |a: u32, b: u32| {
            let (x, y) = (self.numbers[a as usize], self.numbers[b as usize]);
            match (text[a as usize], text[b as usize]) {
                (Some(a), Some(b)) => text_order(a, b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => x.partial_cmp(&y).unwrap_or_else(|| x.total_cmp(&y)),
            }
        };
        let mut places: Vec<u32> = (0..text.len() as u32).collect();
        places.sort_unstable_by(|a, b| order(*a, *b));
        let mut keys = vec![0.0; text.len()];
        let mut key = 0.0;
        for (i, at) in places.iter().enumerate() {
            if i > 0 && order(places[i - 1], *at).is_ne() {
                key += 1.0;
            }
            keys[*at as usize] = key;
        }
        keys
    }
}
