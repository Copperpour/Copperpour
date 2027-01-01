//! One binary for this crate's integration tests, because each target links the
//! whole crate again (#2140). A new test file goes here, with a `mod` line below.
//!
//! `mock_server_test` and `live_kicad_test` are run by name and keep their own targets.

mod drc_test;
mod flip_footprint_test;
mod footprint_transform_test;
mod live_teardrop_test;
mod mock_kicad_test;
mod proto_manifest_test;
mod stitching_area_test;
mod teardrop_fixture_test;
mod unreachable_reasons;
mod unread_fields_test;

#[path = "../../../test-support/live_kicad_socket.rs"]
mod live_kicad_socket;
#[path = "../mock_kicad/mod.rs"]
mod mock_kicad;
#[path = "../teardrop_common/mod.rs"]
mod teardrop_common;
