//! The `pcb_zones` toolset: copper zones and pours, their fill, and stitching plans.

use crate::tools::ToolDef;

pub fn tools() -> Vec<ToolDef> {
    let mut tools = vec![
        super::pcb_board::add_zone_tool(),
        super::pcb_routing::copper_pour_tool(),
        super::pcb_export::refill_zones_tool(),
        super::pcb_zone_stitching::tool(),
        super::pcb_zone_stitching::edge_stitching_tool(),
    ];
    tools.extend(super::pcb_board_zones::tools());
    tools.push(super::pcb_via_stitching_areas::tool());
    tools
}
