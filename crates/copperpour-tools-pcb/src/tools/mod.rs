pub mod autorouting;
mod board_mask_settings;
mod board_render;
mod board_stackup;
mod board_stackup_set;
mod board_stackup_table;
#[cfg(test)]
mod copy_routing_pattern_tests;
mod custom_rules;
#[cfg(test)]
mod design_rules_live_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod design_rules_tests;
#[cfg(test)]
mod modify_trace_tests;
#[cfg(test)]
use crate::router::ToolRouter;
pub mod drc;
mod drc_exclusion_edit;
#[cfg(all(test, unix))]
mod drc_exclusion_edit_tests;
mod drc_exclusions;
mod drc_live;
#[cfg(test)]
mod drc_live_tests;
pub mod drc_severity;
#[cfg(test)]
mod elliptical_outline_tests;
mod export_layers;
mod footprint_fields;
mod interactive_bom;
mod net_lengths;
mod pad_nets;
pub mod pcb_board;
pub mod pcb_board_outline;
pub mod pcb_board_rule_area;
mod pcb_board_zones;
pub mod pcb_components;
pub mod pcb_copper;
mod pcb_copper_apply;
mod pcb_copper_check;
mod pcb_copper_layers;
pub mod pcb_export;
mod pcb_fastener_keepouts;
pub mod pcb_footprint_update;
mod pcb_item_query;
mod pcb_item_transform;
pub mod pcb_routing;
mod pcb_routing_delete;
mod pcb_routing_items;
mod pcb_routing_lock;
mod pcb_routing_net;
pub mod pcb_rules;
mod pcb_teardrops;
pub mod pcb_text;
mod pcb_via_positions;
mod pcb_via_stitching_areas;
mod pcb_zone_stitching;
pub mod pcb_zones;
mod placed_footprint_models;
pub mod placement;
pub mod svg_import;
pub mod verification;
pub(crate) use copperpour_tool_api::tools::*;
pub(crate) use copperpour_tools_library::tools::{
    footprint_graphics, library, library_footprint, pad_primitives, solder_margins,
};
#[cfg(test)]
mod project_file_writer_tests {
    pub(crate) use crate::test_support::{body_of, served_call};
}
