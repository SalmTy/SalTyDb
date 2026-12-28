//! What answering questions about rights has taken in this process, for the
//! measurements (`saltydb-server/tests/rights_perf.rs`) and the tests of
//! how much is asked: a time on a busy machine says little, a count does
//! not depend on it.
//!
//! Nothing here is on a path taken per cell or element: a principal counts
//! for itself (it is one thread's) and adds its counts when it is dropped,
//! the store counts a pass over its texts when it begins.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ELEMENTS: AtomicU64 = AtomicU64::new(0);
static READS: AtomicU64 = AtomicU64::new(0);
static CELLS: AtomicU64 = AtomicU64::new(0);
static GATHERED: AtomicU64 = AtomicU64::new(0);

/// Counts since the process started (see [`taken`]), or between two of
/// them ([`Work::since`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Work {
    /// Passes over every text of a cube: a security cube's rights, the
    /// memberships (and the few other readers of a whole cube of texts).
    pub passes: u64,
    /// The texts those passes went over.
    pub entries: u64,
    /// Rights read one by one in a security cube, a group each (elements,
    /// cubes, dimensions, processes, chores).
    pub reads: u64,
    /// Times an element's right was asked for, known or not.
    pub elements: u64,
    /// Entries of cell security cubes read one by one, all the user's
    /// groups together.
    pub cells: u64,
    /// Entries of what is kept by group that were put together for a set of
    /// groups, or gone over to tell whether it hides anything.
    pub gathered: u64,
}

impl Work {
    /// What was counted after `before` was taken.
    pub fn since(self, before: Work) -> Work {
        Work {
            passes: self.passes - before.passes,
            entries: self.entries - before.entries,
            reads: self.reads - before.reads,
            elements: self.elements - before.elements,
            cells: self.cells - before.cells,
            gathered: self.gathered - before.gathered,
        }
    }
}

/// Counts entries gathered for a set of groups (once a request, or less).
pub(super) fn gathered(entries: usize) {
    if entries > 0 {
        GATHERED.fetch_add(entries as u64, Relaxed);
    }
}

/// The counts now. A principal still alive has not added its own.
pub fn taken() -> Work {
    let (passes, entries) = saltydb_store::store::text_passes();
    let [reads, elements, cells, gathered] = [&READS, &ELEMENTS, &CELLS, &GATHERED].map(|n| n.load(Relaxed));
    Work { passes, entries, reads, elements, cells, gathered }
}

/// One principal's counts, added to the process's when it is dropped.
#[derive(Debug, Default)]
pub(super) struct Asked {
    pub(super) reads: std::cell::Cell<u64>,
    pub(super) elements: std::cell::Cell<u64>,
}

impl Asked {
    #[inline]
    pub(super) fn count(at: &std::cell::Cell<u64>, more: usize) {
        at.set(at.get() + more as u64);
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        for (all, own) in [(&READS, &self.reads), (&ELEMENTS, &self.elements)] {
            if own.get() > 0 {
                all.fetch_add(own.get(), Relaxed);
            }
        }
    }
}

/// (What a principal knows of a cell security cube goes with it.)
impl Drop for super::CellRights {
    fn drop(&mut self) {
        CELLS.fetch_add(self.asked.places() as u64, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{Principal, CLIENT_GROUPS};
    use crate::{CellValue, Database, DatabaseConfig, ElementType, Op};

    /// Rights on processes and chores are those read anew for every
    /// question, whatever was asked before, and each is read once: of three
    /// groups, for a process and a chore of one name with other rights, by
    /// another spelling, for a name nothing is listed under, and after a
    /// right was written while the principal lives.
    #[test]
    fn rights_on_processes_and_chores_are_read_once() {
        use crate::security::{Level, CHORES, CHORE_SECURITY, GROUPS, PROCESSES, PROCESS_SECURITY};
        let dir = tempfile::tempdir().unwrap();
        let mut config = DatabaseConfig::in_dir("Listed", dir.path());
        config.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(config).unwrap();
        let teams = ["one", "two", "three"];
        let mut ops: Vec<Op> = teams.iter().map(|g| Op::CreateGroup { name: (*g).into() }).collect();
        ops.push(Op::CreateUser { name: "u".into(), friendly_name: None, password_hash: None, enabled: true });
        ops.push(Op::SetUserGroups { user: "u".into(), groups: teams.map(String::from).to_vec() });
        db.execute(ops).unwrap();
        // (The list of the processes is there with the first group.)
        let mut ops = vec![Op::CreateDimension { name: CHORES.into() }];
        for (security, list) in [(PROCESS_SECURITY, PROCESSES), (CHORE_SECURITY, CHORES)] {
            ops.extend((0..6).map(|i| Op::AddElement {
                dimension: list.into(),
                hierarchy: String::new(),
                name: format!("Job {i}"),
                element_type: ElementType::Numeric,
            }));
            ops.push(Op::CreateCube { name: security.into(), dimensions: vec![list.into(), GROUPS.into()] });
        }
        db.execute(ops).unwrap();
        let put = |cube: &str, job: usize, group: &str, level: &str| {
            let at = [format!("Job {job}").as_str().into(), group.into()];
            db.write_cell(cube, &at, CellValue::String(level.into())).unwrap();
        };
        put(PROCESS_SECURITY, 0, "one", "READ");
        put(PROCESS_SECURITY, 1, "three", "READ");
        put(PROCESS_SECURITY, 2, "two", "NONE");
        put(PROCESS_SECURITY, 2, "three", "READ");
        put(CHORE_SECURITY, 0, "two", "NONE");
        put(CHORE_SECURITY, 3, "two", "READ");
        let model = db.model();
        let who = || Principal::for_user(&model, "u").unwrap();
        let names = |upper: bool| {
            (0..7).map(move |i| if upper { format!("JOB{i}") } else { format!("Job {i}") }).collect::<Vec<_>>()
        };
        let anew = || -> Vec<(Level, Level)> {
            names(false).iter().map(|n| (who().process_level(&model, n), who().chore_level(&model, n))).collect()
        };
        let p = who();
        let asked = |upper| -> Vec<(Level, Level)> {
            names(upper).iter().map(|n| (p.process_level(&model, n), p.chore_level(&model, n))).collect()
        };
        let want = anew();
        assert_eq!(want[0], (Level::Read, Level::None));
        assert_eq!(want[2], (Level::Read, Level::None));
        assert_eq!(want[3], (Level::None, Level::Read));
        assert_eq!(asked(false), want);
        // (Six of each listed, three groups; `Job 6` is no element.)
        assert_eq!(p.asked.reads.get(), 2 * 6 * 3);
        assert_eq!((asked(false), asked(true)), (want.clone(), want));
        assert_eq!(p.asked.reads.get(), 2 * 6 * 3, "asked again");
        put(PROCESS_SECURITY, 4, "one", "READ");
        assert_eq!(p.process_level(&model, "Job 4"), Level::Read, "a right written since");
        assert_eq!(asked(false), anew());
    }

    /// What a principal is asked is counted by it, a read for each group
    /// read, and is the process's once it is dropped; the pass over the
    /// memberships that made it is counted with the texts it went over.
    #[test]
    fn what_is_asked_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DatabaseConfig::in_dir("Work", dir.path());
        config.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(config).unwrap();
        let user = Op::CreateUser { name: "u".into(), friendly_name: None, password_hash: None, enabled: true };
        let groups = vec!["one".to_string(), "two".to_string()];
        db.execute(vec![
            Op::CreateGroup { name: "one".into() },
            Op::CreateGroup { name: "two".into() },
            user,
            Op::SetUserGroups { user: "u".into(), groups },
            Op::CreateDimension { name: "D".into() },
            Op::AddElement {
                dimension: "D".into(),
                hierarchy: String::new(),
                name: "a".into(),
                element_type: ElementType::Numeric,
            },
            Op::CreateCube {
                name: "}ElementSecurity_D".into(),
                dimensions: vec!["D".into(), crate::security::GROUPS.into()],
            },
        ])
        .unwrap();
        db.write_cell("}ElementSecurity_D", &["a".into(), "two".into()], CellValue::String("READ".into())).unwrap();
        let model = db.model();
        let texts = model.cube(CLIENT_GROUPS).unwrap().stored_cells().1 as u64;
        assert_eq!(texts, 2);
        // (Other tests of this process count too: no less than this.)
        let before = taken();
        let p = Principal::for_user(&model, "u").unwrap();
        let made = taken().since(before);
        assert!(made.passes >= 1 && made.entries >= texts, "{made:?}");
        for _ in 0..3 {
            assert!(p.element_level(&model, "D", 0).can_read());
        }
        assert_eq!((p.asked.elements.get(), p.asked.reads.get()), (3, 2), "read once, in both groups");
        let before = taken();
        drop(p);
        let dropped = taken().since(before);
        assert!(dropped.elements >= 3 && dropped.reads >= 2, "{dropped:?}");
    }
}
