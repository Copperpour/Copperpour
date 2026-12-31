//! The `copperpour_plugin` shared library, which embeds the server in KiCad.
//!
//! It only re-exports the C ABI of `crates/copperpour/src/ffi.rs`. Being its own
//! crate keeps server and test builds from linking the library (#2140).

pub use copperpour_embedded::*;
