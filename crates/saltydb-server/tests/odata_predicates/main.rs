//! OData `$filter` predicates on the shared fixture (`odata_common`), one
//! module per area: boolean logic, lambdas, lambdas inside lambdas, string
//! functions, and arithmetic and types. One binary so the fixture is built
//! and the tests are linked once.

#[path = "../odata_common/mod.rs"]
mod odata_common;

mod arithmetic_types;
mod bool_logic;
mod lambdas;
mod nested_lambdas;
mod string_functions;
