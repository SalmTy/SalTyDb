//! The decisions the catalog keeps on transactions committed in two phases:
//! the last so many commits, and the last so many aborts.
//!
//! Every entry of the catalog is applied to a copy of the model, which shares
//! with the one before all that the entry does not change. So what is kept is
//! in parts of a fixed size, of which a decision made changes the newest, and
//! one let go of the oldest: the rest is shared. (Kept as one map, it was
//! copied whole for every commit in two phases, with 100,000 ids in it, and
//! shifted whole for every decision let go of.)
//!
//! Commits and aborts are counted apart: a transaction that was aborted for
//! want of a decision, its coordinator having stood still, is not committed by
//! that one however many others were committed meanwhile.

use std::collections::VecDeque;
use std::sync::Arc;

/// Ids in a part.
const PART: usize = 1000;

type Ids = indexmap::IndexSet<Arc<str>, rustc_hash::FxBuildHasher>;

/// Ids in the order they came, oldest first.
#[derive(Debug, Clone, Default)]
struct Queue {
    /// Those older than any in `parts`: passed over as others were let go of.
    passed: Arc<Vec<Arc<str>>>,
    parts: VecDeque<Arc<Ids>>,
    /// How many of the first part are let go of, or passed over.
    gone: usize,
    len: usize,
}

impl Queue {
    fn has(&self, txid: &str) -> bool {
        // (The newest first: what is asked for was decided a moment ago.)
        let at = |(n, part): (usize, &Arc<Ids>)| part.get_index_of(txid).is_some_and(|i| n > 0 || i >= self.gone);
        self.parts.iter().enumerate().rev().any(at) || self.passed.iter().any(|t| **t == *txid)
    }

    fn push(&mut self, txid: &str) {
        if self.parts.back().is_none_or(|p| p.len() >= PART) {
            self.parts.push_back(Arc::default());
        }
        let last = self.parts.back_mut().expect("a part");
        Arc::make_mut(last).insert(txid.into());
        self.len += 1;
    }

    /// Takes the oldest that is not `awaited` out.
    fn let_go(&mut self, awaited: impl Fn(&str) -> bool) -> Option<Arc<str>> {
        if let Some(i) = self.passed.iter().position(|t| !awaited(t)) {
            self.len -= 1;
            return Some(Arc::make_mut(&mut self.passed).remove(i));
        }
        loop {
            let first = self.parts.front()?;
            let Some(txid) = first.get_index(self.gone).cloned() else {
                // (Never the one that is written to, unless it is full.)
                if first.len() < PART {
                    return None;
                }
                self.parts.pop_front();
                self.gone = 0;
                continue;
            };
            self.gone += 1;
            if awaited(&txid) {
                Arc::make_mut(&mut self.passed).push(txid);
                continue;
            }
            self.len -= 1;
            return Some(txid);
        }
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        let kept = self.parts.iter().enumerate().flat_map(|(n, p)| p.iter().skip(if n == 0 { self.gone } else { 0 }));
        self.passed.iter().chain(kept).map(|t| &**t)
    }
}

/// See the module.
#[derive(Debug, Clone, Default)]
pub(crate) struct Decisions {
    commits: Queue,
    aborts: Queue,
}

impl Decisions {
    /// Whether the transaction was committed, where it was decided and that is
    /// kept.
    pub(crate) fn get(&self, txid: &str) -> Option<bool> {
        match (self.commits.has(txid), self.aborts.has(txid)) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        }
    }

    /// Records a decision on a transaction that has none.
    pub(crate) fn insert(&mut self, txid: &str, commit: bool) {
        self.of(commit).push(txid);
    }

    fn of(&mut self, commit: bool) -> &mut Queue {
        match commit {
            true => &mut self.commits,
            false => &mut self.aborts,
        }
    }

    /// Whether there are more than `most` commits, or aborts.
    pub(crate) fn has_more_than(&self, most: usize) -> bool {
        self.commits.len > most || self.aborts.len > most
    }

    /// Lets the oldest go of those `awaited` does not name, past `most` of the
    /// commits and as many aborts, and gives them.
    pub(crate) fn let_go(&mut self, most: usize, awaited: impl Fn(&str) -> bool) -> Vec<Arc<str>> {
        let mut gone = Vec::new();
        for queue in [&mut self.commits, &mut self.aborts] {
            while queue.len > most {
                let Some(txid) = queue.let_go(&awaited) else { break };
                gone.push(txid);
            }
        }
        gone
    }

    /// All of them, the commits first, each oldest first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.commits.iter().map(|t| (t, true)).chain(self.aborts.iter().map(|t| (t, false)))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.commits.len + self.aborts.len
    }

    /// How many ids are in parts that are not the same as in `before`.
    #[cfg(test)]
    pub(crate) fn copied_since(&self, before: &Decisions) -> usize {
        let there = |p: &&Arc<Ids>| before.commits.parts.iter().chain(&before.aborts.parts).any(|b| Arc::ptr_eq(b, p));
        self.commits.parts.iter().chain(&self.aborts.parts).filter(|p| !there(p)).map(|p| p.len()).sum()
    }
}

impl FromIterator<(String, bool)> for Decisions {
    fn from_iter<T: IntoIterator<Item = (String, bool)>>(kept: T) -> Decisions {
        let mut all = Decisions::default();
        for (txid, commit) in kept {
            all.insert(&txid, commit);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is kept, and what is let go of, is what one list in order would
    /// have, whatever is awaited meanwhile; also read back from its stored form.
    #[test]
    fn they_are_kept_and_let_go_of_as_in_one_list() {
        let mut all = Decisions::default();
        let mut lists: [Vec<String>; 2] = Default::default();
        let mut awaited: Vec<String> = Vec::new();
        let mut seed = 7u64;
        let mut drawn = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for n in 0..12_000 {
            let (txid, commit) = (format!("t{n}"), drawn(4) > 0);
            all.insert(&txid, commit);
            lists[usize::from(!commit)].push(txid.clone());
            if drawn(50) == 0 {
                awaited.push(txid);
            }
            if drawn(60) == 0 && !awaited.is_empty() {
                awaited.remove(drawn(awaited.len() as u64) as usize);
            }
            let most = 2500 + awaited.len();
            let mut gone = Vec::new();
            for list in &mut lists {
                while list.len() > most {
                    let Some(i) = list.iter().position(|t| !awaited.contains(t)) else { break };
                    gone.push(list.remove(i));
                }
            }
            let let_go = all.let_go(most, |t| awaited.iter().any(|a| a == t));
            assert_eq!(let_go.iter().map(|t| t.to_string()).collect::<Vec<_>>(), gone, "{n}");
            assert!(gone.iter().all(|t| all.get(t).is_none()), "{n}");
            if n % 500 == 499 {
                let of = |commit: bool| lists[usize::from(!commit)].iter().map(move |t| (t.as_str(), commit));
                let expected: Vec<(&str, bool)> = of(true).chain(of(false)).collect();
                assert_eq!(all.iter().collect::<Vec<_>>(), expected, "{n}");
                assert_eq!(all.len(), expected.len());
                assert!(expected.iter().all(|(t, c)| all.get(t) == Some(*c)));
                if n % 3000 == 2999 {
                    all = all.iter().map(|(t, c)| (t.to_string(), c)).collect();
                }
            }
        }
    }
}
