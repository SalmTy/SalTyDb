//! State made in one model and read again in a later one: a cellset (and
//! a view, a subset, a sandbox) made, then the model changed under it
//! (cells written, rules edited, elements added and deleted, the cube or a
//! dimension deleted and made again under the same name with another
//! shape, picklists, security and holds changed, the sandbox deleted),
//! then read again by every route. Each answer is either the cellset's
//! snapshot, the model as it is now (as documented for each property), or
//! a clean refusal: never a 500, nor another cube's cells.

mod changed_model {
    pub mod batches;
    pub mod cellsets;
    pub mod kit;
    pub mod lifetimes;
    pub mod objects;
    pub mod runs;
    pub mod secured;
    pub mod users;
}
