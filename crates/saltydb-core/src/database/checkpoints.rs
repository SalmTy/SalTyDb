//! Checkpoints: images of the whole database, from which it starts again,
//! and the removal of what they cover.

use super::*;

impl Database {
    /// Writes a checkpoint of the catalog and every shard and deletes the log
    /// segments it covers. Returns the catalog LSN of the checkpoint.
    pub fn checkpoint(&self) -> Result<u64> {
        Ok(self.checkpoint_leaving(false)?.0)
    }

    /// Writes a checkpoint (see [`Self::checkpoint`]); gives its position
    /// and the files it left that it would have removed (an older image or
    /// a run file a reader still has mapped: the next checkpoint tries
    /// again).
    pub(super) fn checkpoint_leaving(&self, force: bool) -> Result<(u64, Vec<PathBuf>)> {
        let _ckpt = self.image_lock("checkpoint")?;
        let dir = &self.config.storage.data_directory;
        let (model, stores, lsn, shard_lsns, sandboxes) = {
            let _gate = crate::cancel::write(&self.gate, || "the database's writers to end".into());
            let lsn = self.wal.last_lsn();
            let logs = self.shards.all_logs();
            let unchanged = logs.iter().all(|(_, l)| l.bytes_since_checkpoint() == 0);
            if !force && unchanged && checkpoint::list_checkpoints(dir)?.last().is_some_and(|(l, _)| *l == lsn) {
                return Ok((lsn, Vec::new()));
            }
            let model = self.model();
            let stores = stores_now(&model);
            // (Copied here: what is written into a sandbox goes into it in
            // place, under the gate shared. The batches are shared.)
            let sandboxes = sandboxes_now(&model);
            let first_new = self.wal.rotate()?;
            debug_assert_eq!(first_new, lsn + 1);
            let mut shard_lsns = Vec::with_capacity(logs.len());
            for (id, log) in &logs {
                let next = log.rotate()?;
                shard_lsns.push((*id, next - 1));
            }
            (model, stores, lsn, shard_lsns, sandboxes)
        };
        let written = self.write_checkpoint(&model, stores, lsn, shard_lsns, sandboxes)?;
        self.after_checkpoint(written)
    }

    /// Writes and names the image of a checkpoint at catalog LSN `lsn` and
    /// the shards' `shard_lsns` (the lock of `image_lock` held): from its
    /// name on it is what the next start begins with.
    pub(super) fn write_checkpoint(
        &self,
        model: &Model,
        stores: Vec<(Arc<Cube>, CellStore)>,
        lsn: u64,
        shard_lsns: Vec<(u32, u64)>,
        sandboxes: Vec<Arc<crate::sandbox::Sandbox>>,
    ) -> Result<Checkpointed<'_>> {
        let dir = &self.config.storage.data_directory;
        let started = std::time::Instant::now();
        let data = image_header(model, &stores, lsn, shard_lsns.clone(), sandboxes);
        // Streamed from the stores' shared runs (the cubes are not copied).
        let refs: Vec<&CellStore> = stores.iter().map(|(_, s)| s).collect();
        let files = checkpoint::RunFiles::new(dir, &self.run_ids);
        let path = checkpoint::write(dir, &data, &refs, &files)?;
        checkpoint::named(dir);
        // What this checkpoint cost to write (runs written before stay).
        self.last_image_bytes.store(fs::metadata(&path).map_or(0, |m| m.len()) + files.written(), Ordering::Relaxed);
        Ok(Checkpointed { lsn, shard_lsns, path, files, started })
    }

    /// Removes what a checkpoint covers (see `checkpoint_leaving`, whose
    /// answer it gives).
    pub(super) fn after_checkpoint(&self, written: Checkpointed<'_>) -> Result<(u64, Vec<PathBuf>)> {
        let Checkpointed { lsn, shard_lsns, path, files, started } = written;
        let dir = &self.config.storage.data_directory;
        self.wal.delete_segments_before(lsn + 1)?;
        self.spills.lock().retain(|(at, path)| {
            if *at <= lsn && fs::remove_file(path).is_ok() {
                checkpoint::step("spill file removed");
            }
            *at > lsn
        });
        let logs: HashMap<u32, Arc<Wal>> = self.shards.all_logs().into_iter().collect();
        for (id, shard_lsn) in &shard_lsns {
            if let Some(log) = logs.get(id) {
                log.delete_segments_before(shard_lsn + 1)?;
            }
        }
        let mut left = Vec::new();
        for (old, p) in checkpoint::list_checkpoints(dir)? {
            if old < lsn {
                match fs::remove_file(&p) {
                    Ok(()) => checkpoint::step("older image removed"),
                    Err(_) => left.push(p),
                }
            }
        }
        left.extend(files.remove_unused());
        tracing::info!(lsn, shards = shard_lsns.len(), path = %path.display(), elapsed_ms = started.elapsed().as_millis() as u64, "checkpoint written");
        Ok((lsn, left))
    }

    /// The lock that keeps checkpoints away, taken for an image of the
    /// whole database (`what`: a checkpoint, a backup) where neither damage
    /// nor a shutdown stands in its way.
    pub(super) fn image_lock(&self, what: &str) -> Result<parking_lot::MutexGuard<'_, ()>> {
        if let Some(reason) = self.damage() {
            return Err(Error::Stored(format!("no {what} is written: {reason}")));
        }
        let lock = self.checkpoint_lock.lock();
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::Stored(format!("no {what} is written: the database is shut down")));
        }
        Ok(lock)
    }

    /// Removes deleted and overwritten cell values from the data folder's
    /// files at once: merges every cube's runs into one (which leaves out
    /// the cells removed), writes a checkpoint (which removes the log
    /// segments, the older image and the run files that held them), and
    /// removes the damaged log tails kept beside log segments. Backups,
    /// sandboxes and the audit log are not reached.
    pub fn purge_deleted(&self) -> Result<PurgeReport> {
        let started = Instant::now();
        let dir = self.config.storage.data_directory.clone();
        let before = files_under(&dir);
        let cubes = self.model().cubes().filter(|c| c.merge_all()).count();
        let (lsn, mut left) = self.checkpoint_leaving(true)?;
        for path in before.iter().filter(|p| p.extension().is_some_and(|x| x == "damaged")) {
            if fs::remove_file(path).is_err() && path.exists() {
                left.push(path.clone());
            }
        }
        let removed = before.iter().filter(|p| !p.exists()).count();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        tracing::info!(lsn, cubes, removed, left = left.len(), elapsed_ms, "deleted values purged");
        Ok(PurgeReport { lsn, cubes, removed, left, elapsed_ms })
    }
}

/// What [`Database::purge_deleted`] did: the checkpoint's position, the
/// cubes merged, how many files went and those that could not go yet.
#[derive(Debug, Clone)]
pub struct PurgeReport {
    pub lsn: u64,
    pub cubes: usize,
    pub removed: usize,
    pub left: Vec<PathBuf>,
    pub elapsed_ms: u64,
}

/// A checkpoint whose image is written and named (see
/// `Database::write_checkpoint`).
pub(super) struct Checkpointed<'a> {
    lsn: u64,
    shard_lsns: Vec<(u32, u64)>,
    path: PathBuf,
    files: checkpoint::RunFiles<'a>,
    started: Instant,
}

/// Every file under a folder, in its folders too.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(e.path()),
                Ok(t) if t.is_file() => out.push(e.path()),
                _ => {}
            }
        }
    }
    out
}
