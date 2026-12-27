//! The `autorouting` toolset: the Specctra DSN export and SES import, with the
//! `freerouting` feature the Freerouting tools that route between them, and the
//! import of a board another program routed.

use crate::tools::ToolDef;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    let mut tools = vec![super::pcb_export::specctra_dsn_tool()];
    #[cfg(feature = "freerouting")]
    tools.extend(copperpour_routing::autorouting::freerouting::tools());
    tools.extend(super::pcb_routing::specctra_ses_tools());
    tools.push(super::pcb_copper_apply::routed_board_import::tool());
    tools
}
