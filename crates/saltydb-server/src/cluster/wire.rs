//! The form cellsets of MDX run on another node take on the wire.

use super::*;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WireMember {
    pub(super) dimension: String,
    pub(super) hierarchy: String,
    pub(super) element: Option<ElementId>,
    pub(super) name: String,
    pub(super) unique_name: String,
    pub(super) ordinal: i64,
    pub(super) weight: f64,
    pub(super) attributes_only: Option<Vec<String>>,
}

/// An axis as the engine holds it: each member that is on it once, and
/// the tuples as rows of where their members are.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WireAxis {
    pub(super) hierarchies: Vec<(String, String)>,
    pub(super) members: Vec<WireMember>,
    /// Members a tuple, and tuples.
    pub(super) width: u32,
    pub(super) len: u32,
    /// For every place of every tuple, in order: the index of its member,
    /// and the two display flags it has there.
    #[serde(with = "saltydb_core::columns::whole")]
    pub(super) places: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WireCellset {
    pub(super) database: Option<String>,
    pub(super) cube: String,
    pub(super) axes: Vec<WireAxis>,
    /// The result's columns as they are: written out and read back without
    /// a cell put together on either side.
    pub(super) cells: mdx::Cells,
    pub(super) cell_properties: Option<Vec<String>>,
    pub(super) flags_pending: bool,
    /// The positions of the shards it was read of (see `Msg::ReadCells`).
    pub(super) positions: Vec<(u32, u64)>,
}

impl From<CellsetResult> for WireCellset {
    fn from(r: CellsetResult) -> Self {
        WireCellset {
            positions: Vec::new(),
            cell_properties: r.cell_properties,
            flags_pending: r.flags_pending,
            database: r.database,
            cube: r.cube,
            axes: r
                .axes
                .into_iter()
                .map(|a| {
                    let (width, len, places) = a.tuples.places();
                    WireAxis {
                        hierarchies: a.hierarchies.iter().map(|(d, h)| (d.name().to_string(), h.clone())).collect(),
                        members: a
                            .tuples
                            .members()
                            .iter()
                            .map(|m| WireMember {
                                dimension: m.dimension.name().to_string(),
                                hierarchy: (&*m.hierarchy).into(),
                                element: m.element,
                                name: (&*m.name).into(),
                                unique_name: (&*m.unique_name).into(),
                                ordinal: m.ordinal,
                                weight: m.weight,
                                attributes_only: m.attributes_only.as_ref().map(|a| (**a).clone()),
                            })
                            .collect(),
                        width: width as u32,
                        len: len as u32,
                        places: places.flat_map(|(member, info, above)| [member, info, above]).collect(),
                    }
                })
                .collect(),
            cells: r.cells,
        }
    }
}

impl WireCellset {
    /// Rebuilds a cellset against this node's (replicated) model.
    pub(super) fn into_result(self, model: &Model) -> Result<CellsetResult> {
        let dim = |name: &str| model.dimension(name).cloned();
        let mut axes = Vec::with_capacity(self.axes.len());
        for a in self.axes {
            let hierarchies =
                a.hierarchies.iter().map(|(d, h)| Ok((dim(d)?, h.clone()))).collect::<Result<Vec<_>>>()?;
            let mut members = Vec::with_capacity(a.members.len());
            for m in a.members {
                members.push(AxisMember {
                    dimension: dim(&m.dimension)?,
                    hierarchy: (&*m.hierarchy).into(),
                    element: m.element,
                    name: (&*m.name).into(),
                    unique_name: (&*m.unique_name).into(),
                    ordinal: m.ordinal,
                    weight: m.weight,
                    attributes_only: m.attributes_only.map(Arc::new),
                });
            }
            if !a.places.len().is_multiple_of(3) {
                return Err(io_err("an axis of a result from another node is cut short"));
            }
            let places = a.places.as_chunks::<3>().0.iter().map(|p| (p[0], p[1], p[2]));
            let tuples = mdx::Tuples::from_places(members, a.width as usize, a.len as usize, places)
                .ok_or_else(|| io_err("an axis of a result from another node names members it does not carry"))?;
            axes.push(AxisResult { hierarchies, tuples });
        }
        Ok(CellsetResult {
            flags_pending: self.flags_pending,
            database: self.database,
            cube: self.cube,
            axes,
            cells: self.cells,
            cell_properties: self.cell_properties,
        })
    }
}
