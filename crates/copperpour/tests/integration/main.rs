//! One binary for this crate's integration tests, because each target links the
//! whole crate again (#2140). A new test file goes here, with a `mod` line below.
//!
//! CI and `scripts/live-ipc-tests.sh` run the targets beside this directory by name.

mod asset_references;
mod database_library_secrets;
mod plugin_ffi;
mod portable_skills_cli;
mod protocol_http;
mod protocol_modern;
mod protocol_stdio;
mod schema_migrations;
mod schema_parameter_usage;
mod settings_backup;
mod settings_page;
mod startup_cli;
mod tool_text_references;
mod transaction_cli;
mod update_check;

#[path = "../../../test-support/refusing_proxy.rs"]
mod refusing_proxy;
#[cfg(unix)]
#[path = "../../../test-support/write_executable_script.rs"]
mod write_executable_script;
