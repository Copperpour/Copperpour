//! One binary for this crate's integration tests, because each target links the
//! whole crate again (#2140). A new test file goes here, with a `mod` line below.
//!
//! The end-to-end job runs `conformance_test` by name, and `database_libraries`
//! sets its process's environment, so each keeps its own target.

mod build_commit;
mod connector_pin_signals;
mod fixture_files;
mod issue_reporting;
mod label_attachment_connectivity;
mod legacy_read_answers;
mod model_3d_contract;
mod schematic_readability_fixtures;
mod schematic_symbol_rotation;
mod strict_pin_resolution;
mod symbol_extract_parens;
