pub mod config;
mod cross_probe;
mod design_requirements;
pub mod design_review;
mod downgrade;
#[cfg(feature = "jlcpcb")]
pub mod easyeda;
pub mod editor_navigation;
mod fab_profile_jlcpcb;
mod file_compare;
mod import_design;
#[cfg(feature = "jlcpcb")]
pub mod integration;
mod navigation_target;
pub mod pcb_sync;
pub mod project;
pub mod templates;
mod test_points;
mod viewer;
pub use viewer::viewer_cli;

pub(crate) use copperpour_tool_api::tools::*;
#[cfg(feature = "jlcpcb")]
pub(crate) use copperpour_tools_fab::tools::lcsc_packages;
#[cfg(feature = "jlcpcb")]
pub(crate) use copperpour_tools_library::tools::{footprint_graphics, footprint_models};
pub(crate) use copperpour_tools_library::tools::{library, library_footprint};
pub(crate) use copperpour_tools_pcb::tools::{
    drc, pcb_board_outline, pcb_components, pcb_footprint_update, verification,
};
pub(crate) mod pcb_board {
    #[cfg(test)]
    pub(crate) use copperpour_tool_api::test_support::board_mock;
    pub(crate) use copperpour_tools_pcb::tools::pcb_board::*;
}
pub(crate) use copperpour_tools_schematic::tools::{
    sch_analysis, sch_annotate, sch_batch, sch_components, sch_connectivity, sch_hierarchy,
    schematic_drawing_area,
};
