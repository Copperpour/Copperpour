//! One binary for this crate's integration tests, because each target links the
//! whole crate again (#2140). A new test file goes here, with a `mod` line below.

mod label_round_trip;
mod pts_round_trip;
mod schematic_editing;
mod symbol_canonical_attributes;
mod text_round_trip;

#[path = "../common/mod.rs"]
mod common;
