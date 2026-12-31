//! Who is in which group, as the cube of memberships (`}ClientGroups`) has
//! it stored: worked out in one pass over every membership, for whoever
//! asks about many users, and kept with the cube for the sessions and the
//! tokens, which ask about one user each. (Every question about a user went
//! through the memberships of all users: a listing of 5,000 users through
//! 10,000 memberships 5,000 times.)
//!
//! Ids alone are kept: what the groups are called, their order and which of
//! them are gone is the asker's model's to say, and who is an administrator
//! by name and what an identity provider's token gives are added by the
//! asker.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::{CLIENT_GROUPS, GROUPS};
use crate::cube::Cube;
use crate::dimension::ElementId;
use crate::model::Model;

/// The stored memberships at one version of their cube.
#[derive(Debug, Default)]
pub struct Memberships {
    /// The user and the group of each, in the order of the users.
    of_users: Vec<(ElementId, ElementId)>,
    /// The group and the user of each, in the order of the groups: made for
    /// the first who asks who is in a group.
    of_groups: OnceLock<Vec<(ElementId, ElementId)>>,
}

/// The second of each pair whose first is `id`, of pairs in order.
fn of(pairs: &[(ElementId, ElementId)], id: ElementId) -> impl Iterator<Item = ElementId> + '_ {
    let from = pairs.partition_point(|p| p.0 < id);
    pairs[from..].iter().take_while(move |p| p.0 == id).map(|p| p.1)
}

impl Memberships {
    fn read(cube: &Cube) -> Memberships {
        let mut of_users = Vec::with_capacity(cube.stored_cells().1);
        cube.with_store(|store| {
            store.for_each_text(|k, v| {
                if !v.trim().is_empty() {
                    of_users.push((k[0], k[1]));
                }
            });
        });
        of_users.sort_unstable();
        Memberships { of_users, of_groups: OnceLock::new() }
    }

    /// The memberships as the model has them now, for whoever asks about
    /// many users: those kept with the cube, or read in one pass.
    pub fn of(model: &Model) -> Arc<Memberships> {
        match model.cube(CLIENT_GROUPS) {
            Ok(cube) => cube.kept_memberships().all(cube),
            Err(_) => Arc::default(),
        }
    }

    /// The groups a user is in, by their ids (in no order).
    pub(super) fn groups_of(&self, user: ElementId) -> impl Iterator<Item = ElementId> + '_ {
        of(&self.of_users, user)
    }

    /// The users in a group, by their ids (in no order).
    pub fn users_in(&self, group: ElementId) -> impl Iterator<Item = ElementId> + '_ {
        let of_groups = self.of_groups.get_or_init(|| {
            let mut all: Vec<_> = self.of_users.iter().map(|(u, g)| (*g, *u)).collect();
            all.sort_unstable();
            all
        });
        of(of_groups, group)
    }

    fn bytes(&self) -> usize {
        std::mem::size_of::<(ElementId, ElementId)>()
            * (self.of_users.capacity() + self.of_groups.get().map_or(0, Vec::capacity))
    }
}

/// The groups of one user, by their ids (in no order): from the memberships
/// kept with the cube, or by going through them all.
pub(super) fn groups_of(model: &Model, user: ElementId) -> Vec<ElementId> {
    let Ok(cube) = model.cube(CLIENT_GROUPS) else { return Vec::new() };
    if model.dimension(GROUPS).is_err() {
        return Vec::new();
    }
    if let Some(all) = cube.kept_memberships().for_one(cube) {
        return all.groups_of(user).collect();
    }
    let mut ids = Vec::new();
    cube.with_store(|store| {
        store.for_each_text(|k, v| {
            if k[0] == user && !v.trim().is_empty() {
                ids.push(k[1]);
            }
        });
    });
    ids
}

/// Whether a user is in a group, by their ids, as the cube has it stored.
pub(super) fn holds(model: &Model, user: ElementId, group: ElementId) -> bool {
    groups_of(model, user).contains(&group)
}

/// The memberships kept with their cube, of one version of it: asked about
/// once at a version (an import that adds one user at a time asks so), they
/// are gone through for that user; the second question has them kept.
#[derive(Debug, Default)]
pub(crate) struct KeptMemberships {
    slot: parking_lot::Mutex<Slot>,
    /// Somebody is reading them to be kept: nobody waits for it.
    reading: AtomicBool,
}

#[derive(Debug, Default)]
struct Slot {
    /// The version last asked about.
    version: Option<u64>,
    kept: Option<Arc<Memberships>>,
}

/// (Given up also where the pass ends in a panic.)
struct Reading<'a>(&'a AtomicBool);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl KeptMemberships {
    /// The memberships as this thread reads the cube, where they are kept
    /// or are now, the version having been asked about before.
    fn for_one(&self, cube: &Cube) -> Option<Arc<Memberships>> {
        let version = current(cube)?;
        {
            let mut slot = self.slot.lock();
            if slot.version != Some(version) {
                // (Never back to an older one.)
                if slot.version < Some(version) {
                    *slot = Slot { version: Some(version), kept: None };
                }
                return None;
            }
            if let Some(kept) = &slot.kept {
                cube.used();
                return Some(kept.clone());
            }
        }
        if self.reading.swap(true, Ordering::AcqRel) {
            return None;
        }
        let _reading = Reading(&self.reading);
        Some(self.keep(cube, version))
    }

    /// The memberships as this thread reads the cube, by one pass at most.
    fn all(&self, cube: &Cube) -> Arc<Memberships> {
        let Some(version) = current(cube) else { return Arc::new(Memberships::read(cube)) };
        {
            let slot = self.slot.lock();
            if let Some(kept) = slot.kept.as_ref().filter(|_| slot.version == Some(version)) {
                cube.used();
                return kept.clone();
            }
        }
        self.keep(cube, version)
    }

    /// Reads them, and keeps them where they are still those of `version`.
    fn keep(&self, cube: &Cube, version: u64) -> Arc<Memberships> {
        let all = {
            let _charged = cube.charging();
            Arc::new(Memberships::read(cube))
        };
        // (A write publishes its version while it holds the cells: with the
        // version the same after the pass, nothing newer was read.)
        if current(cube) == Some(version) {
            let mut slot = self.slot.lock();
            if slot.version <= Some(version) {
                *slot = Slot { version: Some(version), kept: Some(all.clone()) };
                cube.used();
            }
        }
        all
    }

    pub(crate) fn bytes(&self) -> usize {
        self.slot.lock().kept.as_ref().map_or(0, |m| m.bytes())
    }

    pub(crate) fn clear(&self) {
        *self.slot.lock() = Slot::default();
    }
}

/// The version this thread reads a cube at, where what is worked out from
/// it may be shared: not that of a transaction's or a sandbox's own copy,
/// nor one the cube has moved on from.
pub(super) fn current(cube: &Cube) -> Option<u64> {
    let version = cube.read_version();
    (!cube.is_private() && version == cube.data_version()).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{Principal, CLIENTS};
    use crate::{Database, DatabaseConfig, Op};

    fn boats(dir: &std::path::Path) -> Arc<Database> {
        let mut c = DatabaseConfig::in_dir("Boats", dir);
        c.storage.sync_mode = crate::config::SyncMode::Never;
        let db = Database::open(c).unwrap();
        let user = Op::CreateUser { name: "kim".into(), friendly_name: None, password_hash: None, enabled: true };
        db.execute(vec![user, Op::CreateGroup { name: "Crew".into() }, Op::CreateGroup { name: "Deck".into() }])
            .unwrap();
        db
    }

    fn put(db: &Database, groups: &[&str]) {
        let groups = groups.iter().map(|g| g.to_string()).collect();
        db.execute(vec![Op::SetUserGroups { user: "kim".into(), groups }]).unwrap();
    }

    fn kim(model: &Model) -> Vec<String> {
        Principal::for_user(model, "kim").unwrap().groups
    }

    /// A membership written while they are read to be kept: what was read
    /// is that request's own, and not kept as either version's. Read by
    /// somebody already, they are gone through and nobody waits.
    #[test]
    fn what_was_read_across_a_write_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = boats(dir.path());
        put(&db, &["Crew"]);
        let model = db.model();
        let cube = model.cube(CLIENT_GROUPS).unwrap();
        let kept = cube.kept_memberships();
        let version = current(cube).unwrap();
        let uid = model.dimension(CLIENTS).unwrap().lookup_default("kim").unwrap();
        put(&db, &["Deck"]);
        // (A pass begun at the version before the write, ended after it.)
        assert_eq!(kept.keep(cube, version).groups_of(uid).count(), 1);
        assert_eq!(kept.bytes(), 0);
        assert_eq!(kim(&model), ["Deck"]);
        // Somebody reads them: the second question, and the third, go
        // through them on their own.
        kept.reading.store(true, Ordering::Release);
        assert_eq!((kim(&model), kim(&model), kept.bytes()), (vec!["Deck".into()], vec!["Deck".into()], 0));
        kept.reading.store(false, Ordering::Release);
        assert_eq!(kim(&model), ["Deck"]);
        assert!(kept.bytes() > 0 && !kept.reading.load(Ordering::Acquire));
        // One kept at a newer version is not taken for one of before it.
        let newer = current(cube).unwrap();
        kept.slot.lock().version = Some(newer + 1);
        assert_eq!((kim(&model), kept.slot.lock().version), (vec!["Deck".into()], Some(newer + 1)));
    }

    /// A pass that ends in a panic leaves the place to the next.
    #[test]
    fn a_reader_that_panics_makes_way() {
        let flag = AtomicBool::new(true);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _reading = Reading(&flag);
            panic!("the pass ended");
        }));
        assert!(!flag.load(Ordering::Acquire));
    }
}
