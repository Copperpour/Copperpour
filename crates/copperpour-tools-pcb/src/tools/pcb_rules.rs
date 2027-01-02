//! The `pcb_rules` toolset: board design rules, custom rules, solder mask
//! settings, predefined sizes, netclasses, tuning profiles and net chains.

use crate::tools::ToolDef;

pub fn tools() -> Vec<ToolDef> {
    let mut tools = super::verification::design_rule_tools();
    tools.extend([
        super::custom_rules::tool(),
        super::custom_rules::delete_tool(),
        super::custom_rules::list_tool(),
    ]);
    tools.extend(super::board_mask_settings::tools());
    tools.extend(super::pcb_routing::netclass_tools());
    tools.extend(super::pcb_routing::tuning_profile_tools());
    tools.push(super::net_chains::tool());
    tools
}
