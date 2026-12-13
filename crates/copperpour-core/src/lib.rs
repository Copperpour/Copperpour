pub use copperpour_tool_api::app_dirs;
#[cfg(feature = "freerouting")]
pub(crate) mod autorouting;
pub use copperpour_tool_api::config_resolution;
#[cfg(test)]
mod core_contract_tests;
pub use copperpour_tool_api::design_hash;
pub(crate) mod fab;
pub mod guidance;
pub(crate) use copperpour_tool_api::hex;
pub mod issue_reporting;
#[cfg(feature = "freerouting")]
pub(crate) mod java_runtime;
pub mod kicad_install {
    pub use copperpour_tool_api::kicad_install::{
        find_cli, find_gui, gui_or_default, pcb_editor_or_default, share_roots,
    };
}
pub mod mcp;
pub(crate) mod model_3d;
pub(crate) mod native_specctra_bridge;
pub use copperpour_tool_api::observability;
pub use copperpour_tool_api::outcome;
pub use copperpour_tool_api::progress;
pub mod router;
pub(crate) mod runtime_info;
pub(crate) mod sourcing;
pub(crate) mod specctra;
pub(crate) mod specctra_ses;
#[cfg(test)]
pub(crate) mod test_support;
pub mod tools;
#[cfg(all(test, unix))]
#[path = "../../test-support/write_executable_script.rs"]
mod write_executable_script;
