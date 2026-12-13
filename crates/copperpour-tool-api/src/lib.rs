pub mod app_dirs;
pub mod config_resolution;
pub mod design_hash;
pub mod hex;
pub mod hooks;
pub mod kicad_install;
pub mod mcp;
pub mod observability;
pub mod outcome;
pub mod progress;
pub mod router;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod tools;
#[cfg(all(any(test, feature = "test-support"), unix))]
#[path = "../../test-support/write_executable_script.rs"]
mod write_executable_script;
