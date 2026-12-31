#[cfg(all(test, unix, feature = "freerouting", feature = "issue-reporting"))]
pub(crate) use copperpour_routing::autorouting;
pub use copperpour_tool_api::app_dirs;
pub use copperpour_tool_api::config_resolution;
#[cfg(test)]
mod core_contract_tests;
pub use copperpour_tool_api::design_hash;
pub use copperpour_tool_api::tool;
#[cfg(feature = "dblib")]
mod dblib;
pub mod guidance;
#[cfg(test)]
pub(crate) use copperpour_tool_api::hex;
pub mod installation {
    pub use crate::runtime_info::prerequisites::check_settings;
    pub use crate::runtime_info::{installed_executable_path, is_kicad_pcm_install};
    pub use copperpour_tool_api::tools::kicad_api_enabled;
}
pub mod issue_reporting;
pub mod kicad_install {
    pub use copperpour_tool_api::kicad_install::{
        find_cli, find_gui, gui_or_default, pcb_editor_or_default, set_running_cli, share_roots,
    };
}
pub mod mcp;
#[cfg(all(test, unix, feature = "native-bridge"))]
pub(crate) use copperpour_routing::native_specctra_bridge;
pub use copperpour_tool_api::observability;
pub use copperpour_tool_api::outcome;
pub use copperpour_tool_api::progress;
pub mod router;
pub(crate) mod runtime_info;
pub(crate) use copperpour_tools_fab::sourcing;
#[cfg(feature = "jlcpcb")]
pub use copperpour_tools_fab::sourcing::catalog::{
    CatalogInstall, default_jlcpcb_db_path, install_jlcpcb_catalog,
};
#[cfg(test)]
pub(crate) mod test_support;
pub mod tools;
#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
#[path = "../../test-support/write_executable_script.rs"]
mod write_executable_script;
