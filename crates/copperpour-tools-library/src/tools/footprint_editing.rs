//! The `footprint_editing` toolset: create, change, rename and delete library footprints.

use crate::tools::ToolDef;

pub fn tools() -> Vec<ToolDef> {
    let mut tools = super::library::footprint_tools();
    tools.extend([
        super::footprint_graphics::tool(),
        super::footprint_metadata::tool(),
        super::footprint_models::tool(),
        super::footprint_rule_areas::tool(),
        super::footprint_rename::tool(),
        super::footprint_delete::tool(),
    ]);
    tools
}
