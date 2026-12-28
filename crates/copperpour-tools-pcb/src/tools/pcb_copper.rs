//! The `pcb_copper` toolset: copper edits on the board open in KiCad (#95).
//! `apply_copper` creates a planned batch of tracks, arcs and through vias in one
//! KiCad commit; deleting and re-netting by UUID list are to follow here.
//! `get_teardrop_settings` and `set_teardrop_settings` read and change native
//! pad and via teardrops (#555). `set_via_positions` batch-moves existing vias (#651).
//! `transform_pcb_items` moves or turns board items as one rigid block (#652);
//! `query_pcb_items` lists the footprints, vias, tracks, arcs, zones, texts, text boxes and
//! graphics in a rectangle (#653).
//! `set_routing_lock` locks or unlocks tracks, arcs and vias by UUID, net or all (#1017);
//! `delete_routing` deletes them and returns a restore plan for `apply_copper` (#95);
//! `set_routing_net` re-nets them onto an existing board net in one live commit (#95).
//! `plan_zone_stitching` finds cut-off pieces of a net's pours and proposes
//! stitching in `apply_copper`'s shape, without writing.
//! `plan_edge_stitching` proposes a via fence along the board edge, also
//! without writing (#1600).
//! `expand_copper_layers` adds inner copper layers (#80).

use crate::tools::ToolDef;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    let mut tools = vec![
        super::pcb_copper_apply::tool(),
        super::pcb_via_positions::tool(),
        super::pcb_routing_lock::tool(),
        super::pcb_routing_delete::tool(),
        super::pcb_routing_net::tool(),
        super::pcb_item_transform::tool(),
        super::pcb_item_query::tool(),
        super::pcb_copper_layers::tool(),
    ];
    tools.extend(super::pcb_teardrops::tools());
    tools
}
