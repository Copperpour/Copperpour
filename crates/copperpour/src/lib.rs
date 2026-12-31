//! The Copperpour server embedded in another process, behind a C ABI.
//!
//! `crates/copperpour-plugin` links this library as the `copperpour_plugin`
//! shared library, which a thin Python action plugin (or KiCad PCM package)
//! can load.

mod config;
mod ffi;
mod logging;
mod transport;

pub use ffi::*;
