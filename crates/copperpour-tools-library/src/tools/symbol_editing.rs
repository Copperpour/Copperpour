//! The `symbol_editing` toolset: create, derive, copy, change, rename and delete
//! library symbols.

use crate::tools::ToolDef;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    let mut tools = super::library::symbol_tools();
    tools.extend([
        super::symbol_derive::tool(),
        super::symbol_copy::tool(),
        super::symbol_rename::tool(),
        super::symbol_fields::tool(),
        super::symbol_graphics::tool(),
        super::symbol_pins::tool(),
        super::symbol_pins::batch_tool(),
        super::symbol_pins::add_tool(),
        super::symbol_pins::delete_tool(),
    ]);
    tools
}
