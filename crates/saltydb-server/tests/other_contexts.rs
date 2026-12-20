//! State made in one context and read in another: an object of one user
//! (a private subset or view, a sandbox, a session subset, a cellset) and
//! the same name in another user's namespace; the same query read by users
//! of other rights, one after another; two databases with cubes,
//! dimensions, elements, subsets, views and sandboxes of the same names
//! and other data, read in turns and edited one at a time; sessions,
//! tokens and the default service root after their user or database
//! changed. Each answer is the context's own: never another user's, nor
//! another database's, nor a 500.

mod other_contexts {
    pub mod caches;
    pub mod elsewhere;
    pub mod kept;
    pub mod kit;
    pub mod namespaces;
    pub mod readers;
    pub mod sessions;
    pub mod twins;
}
