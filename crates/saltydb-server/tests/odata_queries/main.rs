//! OData queries on the shared fixture (`odata_common`) beyond single
//! predicates, one module per area: the fixture itself, nested expansions,
//! ordering and paging, and refusals and element security. One binary so
//! the fixture is built and the tests are linked once.

#[path = "../odata_common/mod.rs"]
mod odata_common;

mod errors_security;
mod expand_nested;
mod fixture;
mod orderby_paging;
