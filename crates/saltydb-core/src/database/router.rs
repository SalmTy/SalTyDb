//! Where the rules of a clustered database's cubes read the cubes other
//! nodes lead.

use super::*;

impl crate::rules::CellRouter for Database {
    fn read(&self, model: &Model, cube: &Cube, coords: &[ElementId]) -> Result<CellValue> {
        self.read_one(model, cube, coords)
    }

    fn read_many(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<CellValue>> {
        self.read_cells(model, cube, coords)
    }

    fn read_telling(&self, model: &Model, cube: &Cube, coords: Places) -> Result<Vec<(CellValue, bool)>> {
        if self.serves_reads(cube) {
            return crate::rules::read_telling(model, cube, &coords.refs());
        }
        self.ask_remote(cube, coords, |remote, coords| {
            remote.read_cells_telling(self.name(), cube.shard(), cube.name(), coords)
        })
    }

    fn read_total(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<CellValue> {
        self.total_at(model, cube, coords, totals)
    }

    fn read_total_telling(
        &self,
        model: &Model,
        cube: &Cube,
        coords: &[ElementId],
        totals: &crate::rules::Totals,
    ) -> Result<(CellValue, bool)> {
        if self.serves_reads(cube) {
            return crate::rules::read_total_telling(model, cube, coords, totals);
        }
        self.remote_total(cube, |remote| {
            remote.read_total_telling(self.name(), cube.shard(), cube.name(), coords, totals)
        })
    }

    fn shared(&self) -> Option<Arc<dyn crate::rules::CellRouter + Send + Sync>> {
        Database::shared(self).map(|db| db as Arc<dyn crate::rules::CellRouter + Send + Sync>)
    }

    fn local(&self, cube: &Cube) -> bool {
        self.serves_reads(cube)
    }
}
