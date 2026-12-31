//! The other nodes of the cluster, as a database asks them.

use super::*;

impl Remote for Cluster {
    fn execute_as(
        &self,
        database: &str,
        shard: Option<u32>,
        ops: Vec<Op>,
        holder: &saltydb_core::Holder,
    ) -> Result<RemoteExecuted> {
        // (Answered here: this node's catalog is as far as it is.)
        let msg = |catalog| Msg::Execute {
            db: database.into(),
            group: shard,
            ops: ops.clone(),
            holder: holder.clone(),
            catalog,
            user: saltydb_core::audit::acting(),
        };
        self.route(
            database,
            shard,
            false,
            &msg(self.catalog_seen(database)),
            || msg(0),
            |m| match m {
                Msg::Executed(r) => Some(r),
                _ => None,
            },
        )
    }

    fn read_cells(&self, database: &str, shard: u32, cube: &str, coords: Places) -> Result<Vec<CellValue>> {
        self.read_cells_from(database, shard, cube, coords, None)
    }

    fn read_total(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        (coords, totals): (&[ElementId], &saltydb_core::rules::Totals),
        through: Option<SandboxAt>,
    ) -> Result<CellValue> {
        let catalog = self.catalog_seen(database);
        let msg = || Msg::ReadTotal {
            db: database.into(),
            cube: cube.into(),
            coords: coords.to_vec(),
            totals: totals.iter().map(|t| t.as_ref().map(|t| t.parts())).collect(),
            telling: false,
            sandbox: through.clone(),
            catalog,
        };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::CellsAt { mut cells, positions } if cells.len() == 1 => {
                self.saw_positions(database, &positions);
                cells.pop()
            }
            _ => None,
        })
    }

    fn read_total_telling(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        (coords, totals): (&[ElementId], &saltydb_core::rules::Totals),
        through: Option<SandboxAt>,
    ) -> Result<(CellValue, bool)> {
        let catalog = self.catalog_seen(database);
        let msg = || Msg::ReadTotal {
            db: database.into(),
            cube: cube.into(),
            coords: coords.to_vec(),
            totals: totals.iter().map(|t| t.as_ref().map(|t| t.parts())).collect(),
            telling: true,
            sandbox: through.clone(),
            catalog,
        };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::CellsToldAt { mut cells, undefined, positions } if cells.len() == 1 => {
                self.saw_positions(database, &positions);
                cells.pop().map(|v| (v, !undefined.is_empty()))
            }
            _ => None,
        })
    }

    fn read_cells_telling(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Places,
        through: Option<SandboxAt>,
    ) -> Result<Vec<(CellValue, bool)>> {
        let catalog = self.catalog_seen(database);
        let msg = || Msg::ReadCellsTelling {
            db: database.into(),
            cube: cube.into(),
            coords: coords.clone(),
            sandbox: through.clone(),
            catalog,
        };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::CellsToldAt { cells, undefined, positions } => {
                self.saw_positions(database, &positions);
                let mut told: Vec<(CellValue, bool)> = cells.into_iter().map(|v| (v, false)).collect();
                for i in undefined {
                    told.get_mut(i as usize)?.1 = true;
                }
                Some(told)
            }
            _ => None,
        })
    }

    fn read_cells_in_sandbox(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Places,
        sandbox: SandboxAt,
    ) -> Result<Vec<CellValue>> {
        self.read_cells_from(database, shard, cube, coords, Some(sandbox))
    }

    fn lock_cube(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        holder: u64,
        wait: Duration,
        lease: Duration,
    ) -> Result<u64> {
        let msg = |catalog| Msg::LockCube {
            db: database.into(),
            cube: cube.into(),
            holder,
            wait_ms: wait.as_millis() as u64,
            lease_ms: lease.as_millis() as u64,
            catalog,
        };
        self.route(
            database,
            Some(shard),
            true,
            &msg(self.catalog_seen(database)),
            || msg(0),
            |m| match m {
                Msg::Locked { lsn } => Some(lsn),
                _ => None,
            },
        )
    }

    fn unlock_cube(&self, database: &str, shard: u32, cube: &str, holder: u64) -> Result<()> {
        let msg = || Msg::UnlockCube { db: database.into(), cube: cube.into(), holder };
        self.route(database, Some(shard), true, &msg(), msg, ok)
    }

    fn renew_cube(&self, database: &str, shard: u32, cube: &str, holder: u64, lease: Duration) -> Result<bool> {
        let msg = || Msg::RenewCube {
            db: database.into(),
            cube: cube.into(),
            shard,
            holder,
            lease_ms: lease.as_millis() as u64,
        };
        // (Asked of the next leader well within the lease.)
        let each = (lease / 5).clamp(Duration::from_millis(200), Duration::from_secs(5));
        self.route_within(Some(each), database, Some(shard), true, &msg(), msg, applied)
    }

    fn transfer_cube(&self, database: &str, shard: u32, cube: &str, from: u64, to: u64, lease: Duration) -> Result<()> {
        let msg = || Msg::TransferCube {
            db: database.into(),
            cube: cube.into(),
            shard,
            from,
            to,
            lease_ms: lease.as_millis() as u64,
        };
        self.route(database, Some(shard), true, &msg(), msg, ok)
    }

    fn cube_cells(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        scan: u64,
        (start, limit): (usize, usize),
    ) -> Result<Option<Vec<saltydb_core::CellWrite>>> {
        let msg = || Msg::CubeCells {
            db: database.into(),
            cube: cube.into(),
            scan,
            start: start as u64,
            limit: limit as u64,
        };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::CellPage(cells) => Some(Some(cells)),
            Msg::Applied(false) => Some(None),
            _ => None,
        })
    }

    fn cube_written(&self, database: &str, shard: u32, cube: &str, at: u64) -> Result<u64> {
        let msg = || Msg::CubeWritten { db: database.into(), cube: cube.into(), shard, at };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::Count(n) => Some(n),
            _ => None,
        })
    }

    fn cube_cell_count(&self, database: &str, shard: u32, cube: &str) -> Result<u64> {
        let msg = || Msg::CubeCount { db: database.into(), cube: cube.into() };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::Count(n) => Some(n),
            _ => None,
        })
    }

    fn shard_applied_everywhere(&self, database: &str, shard: u32, index: u64) -> Result<bool> {
        let msg = || Msg::ShardApplied { db: database.into(), shard, index };
        self.route(database, Some(shard), true, &msg(), msg, applied)
    }

    fn follow_catalog(&self, database: &str) {
        if let Ok(db) = self.database(database) {
            let _ = self.catch_up_catalog(&db);
        }
    }

    /// Asked of the catalog's leader alone (see `catalog_committed`), and of the
    /// one a node asked names in its place. An error where it does not answer,
    /// or no node is known to lead: at once, for the caller to ask again.
    /// (Whichever other node answered was taken at its word: the leader of a
    /// shard and one more node, cut off from the catalog's majority together,
    /// took what they had for all there was.)
    fn confirm_catalog(&self, database: &str) -> Result<()> {
        let mut next = self.leader_hint(database, None);
        for _ in 0..3 {
            let Some(node) = next else { break };
            let answer = match node == self.me() {
                true => self.catalog_committed(database),
                false => {
                    let msg = Msg::CatalogCommitted { db: database.into() };
                    self.call(node, &msg, true, Wait::For(CATALOG_ASK))
                }
            };
            match answer {
                Ok(Msg::CatalogAt(at)) => return self.database(database)?.await_catalog_for(at, CATALOG_ASK),
                Ok(Msg::NotLeader { leader }) => next = leader.filter(|l| *l != node),
                _ => break,
            }
        }
        Err(unsent(io_err(format!("no leader tells how far {} is", group_name(database, None)))))
    }

    fn node_number(&self) -> u64 {
        self.me()
    }

    fn membership_applied(&self, _database: &str, membership: &ClusterMembership) {
        if *self.membership.read() != *membership {
            self.apply_membership(membership);
        }
    }

    /// Cube ownership is a lease in the memory of the shard's leader: a
    /// node that has just been elected does not know the ones its
    /// predecessor granted. Before it grants one or takes a write in a term
    /// of its own, it asks every other node which cubes of the shard it
    /// knows to be owned (the old leader, if it is up, what it granted; every
    /// node, what its transactions own there) and takes them up for what is
    /// left of their leases. (Taken up only with the owner's next renewal,
    /// up to a fifth of a lease later, another writer got in between.) A
    /// node that does not answer in time, or that this node could not reach
    /// a moment ago, is not waited for: what its transactions own lapses
    /// then, as when it is cut off from the leader. Done as soon as the node
    /// leads (see `settle_led`); a grant or write that comes first waits.
    ///
    /// Nor does it take a write before its catalog has everything that was
    /// committed (see `settling`): a cube may have been moved to another
    /// shard in what it lacks. (It took the cube to be on the shard still.
    /// The write was acknowledged, dropped by every other node, which had the
    /// move, and gone here too once this node had it.) Tried again for as
    /// long as a request that is sent on is.
    fn settle_owners(&self, database: &str, shard: u32) -> Result<()> {
        let deadline = Instant::now() + ROUTE_TIMEOUT;
        loop {
            match self.settle_shard(database, shard, CATALOG_ASK) {
                Err(e) if is_transport(&e) && Instant::now() < deadline && !self.stop.load(Ordering::Acquire) => {
                    saltydb_core::cancel::check()?;
                    std::thread::sleep(Duration::from_millis(100));
                }
                done => return done.map(drop),
            }
        }
    }

    fn leads_shard(&self, database: &str, shard: u32) -> bool {
        self.raft(database, Some(shard)).is_some_and(|raft| self.is_leader(&raft))
    }

    fn serves_reads(&self, database: &str, shard: u32) -> bool {
        let group = Some(shard);
        let Some(raft) = self.raft(database, group) else { return false };
        if !self.is_leader(&raft) {
            return false;
        }
        // A leader answers reads only while a majority has acknowledged it
        // recently (a lease shorter than the time the others wait before
        // electing another): a leader cut off from the others still takes
        // itself for the leader, and would answer from the past while they
        // go on without it. A lease that has just run out (a slow
        // heartbeat) is waited for briefly.
        if self.members(group).len() <= 1 {
            return true;
        }
        self.leads_now(&raft, database, group)
    }

    fn leader_committed(&self, database: &str, shard: u32) -> Option<u64> {
        let (at, committed) = *self.contact.lock().get(&(database.to_string(), Some(shard)))?;
        (at.elapsed() < CONTACT_FRESH).then_some(committed)
    }

    fn leaf_cells(&self, database: &str, shard: u32, cube: &str, under: Vec<ElementId>) -> Result<LeafCells> {
        self.leaves_from(database, shard, cube, under, None)
    }

    fn leaf_cells_in_sandbox(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        under: Vec<ElementId>,
        sandbox: SandboxAt,
    ) -> Result<LeafCells> {
        self.leaves_from(database, shard, cube, under, Some(sandbox))
    }
}

impl Cluster {
    fn leaves_from(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        under: Vec<ElementId>,
        sandbox: Option<SandboxAt>,
    ) -> Result<LeafCells> {
        let catalog = self.catalog_seen(database);
        let msg = || Msg::LeafCells {
            db: database.into(),
            cube: cube.into(),
            under: under.clone(),
            sandbox: sandbox.clone(),
            catalog,
        };
        self.route(database, Some(shard), true, &msg(), msg, |m| match m {
            Msg::LeavesAt { leaves, positions } => {
                self.saw_positions(database, &positions);
                Some(leaves)
            }
            _ => None,
        })
    }
}
