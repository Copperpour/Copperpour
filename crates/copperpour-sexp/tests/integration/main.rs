//! One binary for this crate's integration tests, because each target links the
//! whole crate again (#2140). A new test file goes here, with a `mod` line below.
//!
//! The end-to-end job runs `variant_fixture_test` by name, and `bare_filename`
//! changes its process's working directory, so each keeps its own target.

mod board_bounds;
mod board_fixtures;
mod kicad_10_99_footprint_frame;
mod proptest_parser;
