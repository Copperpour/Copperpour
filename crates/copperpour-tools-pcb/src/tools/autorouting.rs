//! The `autorouting` toolset: the Specctra DSN export and SES import, and with the
//! `freerouting` feature the Freerouting tools that route between them.

use crate::tools::ToolDef;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    let mut tools = vec![super::pcb_export::specctra_dsn_tool()];
    #[cfg(feature = "freerouting")]
    tools.extend(copperpour_routing::autorouting::freerouting::tools());
    tools.extend(super::pcb_routing::specctra_ses_tools());
    tools
}
