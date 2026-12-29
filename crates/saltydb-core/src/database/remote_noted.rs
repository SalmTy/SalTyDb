//! The other nodes of a cluster, as a database asks them: what they do not
//! answer is written down for the work that asked (see [`crate::unreached`]).

use super::*;
use crate::unreached::noted;

/// [`Remote`] with its errors written down.
pub(super) struct Noted(pub(super) Arc<dyn Remote>);

impl Remote for Noted {
    fn execute(&self, database: &str, shard: Option<u32>, ops: Vec<Op>) -> Result<RemoteExecuted> {
        noted(self.0.execute(database, shard, ops))
    }
    fn execute_as(&self, database: &str, shard: Option<u32>, ops: Vec<Op>, holder: &Holder) -> Result<RemoteExecuted> {
        noted(self.0.execute_as(database, shard, ops, holder))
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
        noted(self.0.lock_cube(database, shard, cube, holder, wait, lease))
    }
    // (Not known to be given up, a cube is let go of with its lease: nothing
    // of the work hangs on it.)
    fn unlock_cube(&self, database: &str, shard: u32, cube: &str, holder: u64) -> Result<()> {
        self.0.unlock_cube(database, shard, cube, holder)
    }
    fn renew_cube(&self, database: &str, shard: u32, cube: &str, holder: u64, lease: Duration) -> Result<bool> {
        self.0.renew_cube(database, shard, cube, holder, lease)
    }
    fn transfer_cube(&self, database: &str, shard: u32, cube: &str, from: u64, to: u64, lease: Duration) -> Result<()> {
        self.0.transfer_cube(database, shard, cube, from, to, lease)
    }
    fn cube_cells(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        scan: u64,
        page: (usize, usize),
    ) -> Result<Option<Vec<CellWrite>>> {
        noted(self.0.cube_cells(database, shard, cube, scan, page))
    }
    fn cube_written(&self, database: &str, shard: u32, cube: &str, at: u64) -> Result<u64> {
        noted(self.0.cube_written(database, shard, cube, at))
    }
    fn cube_cell_count(&self, database: &str, shard: u32, cube: &str) -> Result<u64> {
        noted(self.0.cube_cell_count(database, shard, cube))
    }
    fn shard_applied_everywhere(&self, database: &str, shard: u32, index: u64) -> Result<bool> {
        noted(self.0.shard_applied_everywhere(database, shard, index))
    }
    fn node_number(&self) -> u64 {
        self.0.node_number()
    }
    fn membership_applied(&self, database: &str, membership: &crate::config::ClusterMembership) {
        self.0.membership_applied(database, membership)
    }
    fn settle_owners(&self, database: &str, shard: u32) -> Result<()> {
        noted(self.0.settle_owners(database, shard))
    }
    fn read_cells(&self, database: &str, shard: u32, cube: &str, coords: Places) -> Result<Vec<CellValue>> {
        noted(self.0.read_cells(database, shard, cube, coords))
    }
    fn read_cells_telling(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Places,
        through: Option<SandboxAt>,
    ) -> Result<Vec<(CellValue, bool)>> {
        noted(self.0.read_cells_telling(database, shard, cube, coords, through))
    }
    fn read_total(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        at: (&[ElementId], &crate::rules::Totals),
        through: Option<SandboxAt>,
    ) -> Result<CellValue> {
        noted(self.0.read_total(database, shard, cube, at, through))
    }
    fn read_total_telling(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        at: (&[ElementId], &crate::rules::Totals),
        through: Option<SandboxAt>,
    ) -> Result<(CellValue, bool)> {
        noted(self.0.read_total_telling(database, shard, cube, at, through))
    }
    fn read_cells_in_sandbox(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        coords: Places,
        sandbox: SandboxAt,
    ) -> Result<Vec<CellValue>> {
        noted(self.0.read_cells_in_sandbox(database, shard, cube, coords, sandbox))
    }
    fn serves_reads(&self, database: &str, shard: u32) -> bool {
        self.0.serves_reads(database, shard)
    }
    fn leads_shard(&self, database: &str, shard: u32) -> bool {
        self.0.leads_shard(database, shard)
    }
    fn follow_catalog(&self, database: &str) {
        self.0.follow_catalog(database)
    }
    fn confirm_catalog(&self, database: &str) -> Result<()> {
        self.0.confirm_catalog(database)
    }
    fn leader_committed(&self, database: &str, shard: u32) -> Option<u64> {
        self.0.leader_committed(database, shard)
    }
    fn leaf_cells(&self, database: &str, shard: u32, cube: &str, under: Vec<ElementId>) -> Result<LeafCells> {
        noted(self.0.leaf_cells(database, shard, cube, under))
    }
    fn leaf_cells_in_sandbox(
        &self,
        database: &str,
        shard: u32,
        cube: &str,
        under: Vec<ElementId>,
        sandbox: SandboxAt,
    ) -> Result<LeafCells> {
        noted(self.0.leaf_cells_in_sandbox(database, shard, cube, under, sandbox))
    }
}
