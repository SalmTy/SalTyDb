//! Consensus snapshots: images of the catalog and of a shard written for a
//! node that is behind, and installed by it.

use super::*;
use crate::name::names_equal;

impl Database {
    // ----- consensus snapshots -----

    /// Writes an image of the catalog (dimensions and cube definitions,
    /// control cubes' cells) and returns the catalog LSN it reflects.
    pub fn write_catalog_image<W: std::io::Write>(&self, w: W) -> Result<(u64, W)> {
        let _gate = crate::cancel::read(&self.gate, || "the database's model changes to end".into());
        let lsn = self.wal.last_lsn();
        let model = self.model();
        // Control cubes travel with the catalog; user cubes' cells with their shards.
        let stores: Vec<(Arc<Cube>, CellStore)> = model
            .cubes()
            .filter(|c| c.attribute_dimension().is_none())
            .map(|c| {
                let n = c.dimensions().len();
                (c.clone(), if c.is_control() { c.clone_store() } else { CellStore::new(n, &vec![1; n]) })
            })
            .collect();
        let mut data = image_header(&model, &stores, lsn, Vec::new(), sandboxes_now(&model));
        data.prepared.clear();
        let refs: Vec<&CellStore> = stores.iter().map(|(_, s)| s).collect();
        Ok((lsn, checkpoint::write_image(w, &data, &refs, None)?))
    }

    /// Writes a snapshot of one shard's cells as a manifest and parts (see
    /// `checkpoint::write_snapshot`): the runs are not written again, the
    /// snapshot holds other names of their run files. Returns the shard LSN
    /// it reflects.
    pub fn write_shard_snapshot(&self, shard: u32, manifest: &Path, parts: &Path) -> Result<u64> {
        // No checkpoint meanwhile: it would remove the run files written
        // here before the snapshot has its own names for them.
        let _ckpt = self.checkpoint_lock.lock();
        // The stores are taken with no shard write in flight; the snapshot
        // is written after, without the lock.
        let gate = crate::cancel::write(&self.gate, || "the database's writers to end".into());
        let lsn = self.applied_lsn(Some(shard));
        // (Under the gate: the model published is that of this LSN.)
        let catalog_lsn = self.wal.last_lsn();
        let model = self.model();
        let cubes = shard_cubes(&model, shard);
        let stores: Vec<CellStore> = cubes.iter().map(|c| c.clone_store()).collect();
        drop(gate);
        let data = CheckpointData {
            prepared: model
                .prepared
                .iter()
                .filter(|(_, p)| p.shard == shard)
                .map(|((t, _), v)| (t.clone(), v.clone()))
                .collect(),
            lsn,
            cubes: cubes.iter().map(|c| cube_definition(&model, c)).collect(),
            shard_lsns: vec![(shard, lsn)],
            catalog_lsn,
            ..Default::default()
        };
        let refs: Vec<&CellStore> = stores.iter().collect();
        let files = checkpoint::RunFiles::new(&self.config.storage.data_directory, &self.run_ids);
        checkpoint::write_snapshot(manifest, parts, &data, &refs, &files)?;
        Ok(lsn)
    }

    /// Replaces the catalog with an image taken at catalog LSN `lsn` (a
    /// replica too far behind for the consensus log). Cubes that survive keep
    /// their cells (minus cells of deleted elements).
    ///
    /// A checkpoint makes the state durable before anyone sees it, with the
    /// writers held until then: no shard's entry is applied, and logged, on
    /// a catalog this node would not have if it stopped now. (The checkpoint
    /// came after. An entry of a cube the image has on another shard was in
    /// its shard's log by then; after a stop its cells went to the cube
    /// where it had been, and the image, given again, gave the cube none:
    /// the shard's log was applied. The node lacked them for good. A cell
    /// of a cube only the image has kept the database from opening.)
    pub fn install_catalog_image(&self, lsn: u64, image: impl std::io::Read) -> Result<()> {
        let cache_limit = self.config.engine.consolidation_cache_entries;
        // (Read a frame at a time, as a checkpoint is: the cells of the
        // control cubes were held whole, then put into their stores.)
        let (mut model, _) = restore_streamed(
            |header, cells| checkpoint::read_image(image, None, header, cells),
            cache_limit,
            &self.shards,
        )?;
        {
            let _ckpt = self.image_lock("checkpoint")?;
            let gate = crate::cancel::write(&self.gate, || "the database's writers to end".into());
            let old = self.model();
            let keys: Vec<NameKey> = model.cubes.keys().cloned().collect();
            // The cells this node has for a cube, without those of elements
            // that no longer exist (cleared once the checkpoint has the
            // rest: the model of before is read until then).
            let mut purges: Vec<(Arc<Cube>, usize, Vec<ElementId>)> = Vec::new();
            let mut purge = |model: &Model, kept: &Arc<Cube>| {
                for (pos, dname) in kept.dimensions().iter().enumerate() {
                    let (Ok(before), Ok(after)) = (old.dimension(dname), model.dimension(dname)) else { continue };
                    let dead: Vec<ElementId> = (0..before.id_capacity() as ElementId)
                        .filter(|id| before.element(*id).is_some() && after.element(*id).is_none())
                        .collect();
                    if !dead.is_empty() {
                        purges.push((kept.clone(), pos, dead));
                    }
                }
            };
            // The cubes that are where they were keep their cells (the
            // staging cube of a move under way among them).
            let mut moved: Vec<NameKey> = Vec::new();
            for key in keys {
                let new = model.cubes[&key].clone();
                if new.name().starts_with('}') {
                    continue;
                }
                let same = old
                    .cubes
                    .get(&key)
                    .filter(|prev| prev.created_ms() == new.created_ms() && prev.dimensions() == new.dimensions());
                match same {
                    Some(prev) if prev.moved() == new.moved() => {
                        purge(&model, prev);
                        prev.set_shard(new.shard());
                        model.cubes.insert(key, prev.clone());
                    }
                    _ if new.moved().is_some() => moved.push(key),
                    _ => {}
                }
            }
            // A cube moved in what this node missed (or made and moved): the
            // cells this node has for it, if any, are those of the shard the
            // cube left. Its cells are the copy the move wrote to its
            // staging cube and what was written to the cube since: what this
            // node has applied of the copy (in the staging cube, if it has
            // that one: the one the image names, which the copy's further
            // records are written to, or the one this node had), and the
            // rest as it applies the shard's log (see `stage_shard_write`).
            for key in moved {
                let new = model.cubes[&key].clone();
                let copy = new.moved().and_then(|m| {
                    let staged = NameKey::new(&m.staged);
                    [model.cubes.get(&staged), old.cubes.get(&staged)]
                        .into_iter()
                        .flatten()
                        .find(|s| s.created_ms() == m.staged_created_ms && s.dimensions() == new.dimensions())
                        .cloned()
                });
                if let Some(copy) = copy {
                    purge(&model, &copy);
                    model.cubes.insert(key, Arc::new(new.adopting(&copy)));
                }
            }
            model.prepared = old.prepared.clone();
            // (What is kept for the cellsets read through the sandboxes of
            // before counts on, with what is kept from here on.)
            model.sandbox_kept = old.sandbox_kept.clone();
            model.generation = old.generation + 1;
            let mut shard_lsns = Vec::new();
            for (id, log) in self.shards.all_logs() {
                let at = log.rotate()? - 1;
                self.shards.written_unknown(id, at);
                shard_lsns.push((id, at));
            }
            let sandboxes = sandboxes_now(&model);
            let mut stores = stores_now(&model);
            for (cube, store) in &mut stores {
                for (_, pos, dead) in purges.iter().filter(|(of, _, _)| of.shares_cells_with(cube)) {
                    Cube::purge_copy(store, *pos, dead);
                }
            }
            let written = self.write_checkpoint(&model, stores, lsn, shard_lsns, sandboxes)?;
            // (The records of the catalog's log so far are before the
            // checkpoint's, were it to stop here.)
            self.wal.restart_at(lsn + 1)?;
            {
                // (Cells purged, and the model replaced, as one write.)
                let _applying = crate::cube::Applying::begin();
                for (cube, pos, dead) in &purges {
                    cube.purge(*pos, dead);
                }
                self.publish(model);
            }
            self.visible.store(lsn, Ordering::Release);
            drop(gate);
            self.notify_catalog();
            self.after_checkpoint(written)?;
        }
        // (As where an entry records one: a node that was brought up to date
        // with an image held none of the shards placed on it in what it had
        // missed, and refused the nodes added in it, until it was restarted.)
        if let (Some(m), Some(r)) = (self.model().cluster.clone(), self.remote.read().clone()) {
            r.membership_applied(self.name(), &m);
        }
        Ok(())
    }

    /// Replaces a shard's cells with a snapshot taken at shard LSN `lsn` on
    /// another node and received as its manifest (at `manifest`) and its
    /// parts (files of the directory `parts`): the parts become run files
    /// here (other names of them), which the stores map as their runs.
    ///
    /// Waits first for this node's catalog to reach the catalog LSN the
    /// snapshot was taken with, as a shard's entry waits for the one it was
    /// validated against: the image's cubes are taken by name and
    /// incarnation, and a cube this node's catalog did not have yet (made,
    /// made again or moved here in what the node missed) lost its cells
    /// for good, the shard's log going on after the snapshot.
    pub fn install_shard_snapshot(&self, shard: u32, lsn: u64, manifest: &Path, parts: &Path) -> Result<()> {
        let catalog_lsn = checkpoint::snapshot_catalog_lsn(manifest)?;
        if catalog_lsn > self.wal.last_lsn() {
            // A cube move in the catalog meanwhile waits for this shard to
            // reach the copy's end, which this snapshot holds: it is told
            // (see `wait_shard_to_apply`).
            struct Pending<'a>(&'a Shards, u32);
            impl Drop for Pending<'_> {
                fn drop(&mut self) {
                    self.0.installing.lock().remove(&self.1);
                }
            }
            self.shards.installing.lock().insert(shard, (lsn, catalog_lsn));
            let _pending = Pending(&self.shards, shard);
            self.wait_catalog_to_apply(catalog_lsn)?;
        }
        {
            // No checkpoint until the stores hold the runs (it would remove
            // their files).
            let _ckpt = self.checkpoint_lock.lock();
            let runs = checkpoint::runs_dir(&self.config.storage.data_directory);
            let (layout, ids) = checkpoint::adopt_snapshot(manifest, &runs, parts, &self.run_ids)?;
            let image = checkpoint::snapshot_image(manifest, &layout)?;
            let _gate = crate::cancel::write(&self.gate, || "the database's writers to end".into());
            let model = self.model();
            let cubes = shard_cubes(&model, shard);
            let mut loaders: Vec<crate::store::Loader> = Vec::with_capacity(cubes.len());
            for c in &cubes {
                let caps = model.capacities(c.dimensions())?;
                loaders.push(CellStore::loader(caps.len(), &caps));
            }
            // Image cube position -> local cube position (see `local_cube`).
            let map: std::cell::RefCell<Vec<Option<usize>>> = std::cell::RefCell::new(Vec::new());
            let image_prepared: std::cell::RefCell<Vec<(String, checkpoint::PreparedTx)>> =
                std::cell::RefCell::new(Vec::new());
            let loaders = std::cell::RefCell::new(loaders);
            checkpoint::read_image(
                image,
                Some((&runs, Some(&ids))),
                |h| {
                    *image_prepared.borrow_mut() = h.prepared.clone();
                    *map.borrow_mut() = h.cubes.iter().map(|s| local_cube(&cubes, shard, s, &h.cubes)).collect();
                    Ok(())
                },
                |chunk| {
                    let Some(Some(i)) = map.borrow().get(chunk.cube as usize).copied() else { return Ok(()) };
                    chunk.load_into(&mut loaders.borrow_mut()[i], "shard image")
                },
            )?;
            let mut stores: Vec<Option<CellStore>> =
                loaders.into_inner().into_iter().map(|l| Some(l.finish())).collect();
            for (i, c) in cubes.iter().enumerate() {
                let staged = cubes.iter().position(|s| is_copy_of(c, shard, s.name(), s.created_ms()));
                let Some(staged) = staged else { continue };
                // The move's staging cube is there still. The image has the
                // moved cube too, or was taken before the switch: then the
                // cube's cells are the staging cube's so far. (Two cubes over
                // one store have it once: the cube's cells are the newer.)
                let copy =
                    if c.shares_cells_with(&cubes[staged]) { stores[staged].take() } else { stores[staged].clone() };
                if !map.borrow().contains(&Some(i)) {
                    stores[i] = copy;
                }
            }
            self.shards.written_unknown(shard, lsn);
            for (c, store) in cubes.iter().zip(stores) {
                if let Some(store) = store {
                    c.load_store(store);
                }
            }
            let mut m = (*self.model()).clone();
            let prepared = Arc::make_mut(&mut m.prepared);
            prepared.retain(|_, p| p.shard != shard);
            prepared.extend(image_prepared.into_inner().into_iter().map(|(t, p)| ((t, p.shard), p)));
            m.generation += 1;
            let prepared = |txid: &str| m.prepared.contains_key(&(txid.to_string(), shard));
            self.shards.let_go_finished(shard, lsn, prepared);
            self.publish(m);
            self.shards.log(shard)?.restart_at(lsn + 1)?;
        }
        // Forced: the restarted shard log has nothing in it yet, so an
        // ordinary checkpoint could be skipped and leave the old shard
        // position recorded (a gap on the next start).
        self.checkpoint_leaving(true)?;
        Ok(())
    }
}

/// The cubes whose cells a snapshot of `shard` holds (attribute cubes are
/// the catalog's).
fn shard_cubes(model: &Model, shard: u32) -> Vec<Arc<Cube>> {
    model.cubes().filter(|c| c.attribute_dimension().is_none() && c.shard() == shard).cloned().collect()
}

/// Whether a staging cube (by name and creation time) is the one whose cells
/// the move that brought cube `c` to `shard` gave it.
fn is_copy_of(c: &Cube, shard: u32, name: &str, created_ms: u64) -> bool {
    c.moved().is_some_and(|m| m.shard == shard && m.staged_created_ms == created_ms && names_equal(&m.staged, name))
}

/// The cube of this node's a cube of a shard's snapshot is loaded into, among
/// those the shard has here. This node's catalog may be further than the
/// snapshot's, and have a move the snapshot is from before (see
/// `crate::cube::Moved`):
///
/// - Taken where the copy was being written, the snapshot has the cells under
///   the staging cube's name. That cube may be gone here: the moved cube takes
///   them. (They were dropped, and as the log goes on after the snapshot the
///   node lacked them for good, though it said it was caught up.) Not where
///   the snapshot has the moved cube as well, whose cells are newer.
/// - What it has under the cube's own name is of an earlier stay of the cube
///   on the shard: the copy comes with the log, and what was cleared
///   meanwhile is not in it. Those cells are not the cube's.
fn local_cube(
    cubes: &[Arc<Cube>],
    shard: u32,
    s: &checkpoint::CubeSnapshot,
    all: &[checkpoint::CubeSnapshot],
) -> Option<usize> {
    let same = |s: &checkpoint::CubeSnapshot, c: &Cube| {
        names_equal(&s.name, c.name())
            && s.created_ms == c.created_ms()
            && (s.moved.as_ref() == c.moved() || c.moved().is_none_or(|m| m.shard != shard))
    };
    cubes.iter().position(|c| same(s, c)).or_else(|| {
        cubes.iter().position(|c| is_copy_of(c, shard, &s.name, s.created_ms) && !all.iter().any(|s| same(s, c)))
    })
}
