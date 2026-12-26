//! Drawing and layout checks and preview-first edits of saved schematic sheets.

mod connector_pin_signals;

use super::{
    ToolDef, sch_analysis::handle_check_overlaps,
    sch_layout_score::handle_compare_schematic_layout, sch_page_fit, sch_pin_contacts,
    sch_placement_check, sch_wire_runs,
};
use crate::tool;
use serde_json::json;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![
        connector_pin_signals::tool(),
        overlap_tool_def(),
        sch_page_fit::tool_def(),
        sch_wire_runs::tool_def(),
        compare_tool_def(),
        sch_wire_runs::label_edit_tool_def(),
        sch_pin_contacts::definition(),
        super::sch_cleanup::definition(),
        super::sch_block_placement::definition(),
        super::sch_block_placement::order::definition(),
        sch_placement_check::definition(),
        super::sch_split_plan::tool_def(),
        super::sch_field_autoplace::definition(),
    ]
}

fn overlap_tool_def<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "check_schematic_overlaps",
        "Find overlapping symbols from their transformed drawings and pins: shared body \
             area, a pin running into another symbol's body, or pins \
             meeting anywhere but tip to tip. Pin-tip contact and touching edges are not \
             reported. Also finds \
             conflicting labels at the same location, colliding label, field and free-text \
             note text (`text_overlap`), wires crossing a note (`wire_note_overlap`), \
             wires drawn through a symbol's body (`wire_overlap`), \
             wires crossing label text or visible power symbol Value text (`wire_label_overlap`), \
             wires crossing visible Reference or Value text on ordinary symbols \
             (`wire_field_overlap`), wires crossing a drawn pin name or number \
             (`wire_pin_text_overlap`), wires touching a visible pin's lead but not its tip, \
             which KiCad does not connect (`wire_pin_overlap`), label or field text over a \
             drawn pin number or a pin name outside the body (`pin_text_overlap`), and \
             visible Reference/Value text overlapping its own \
             body (`field_own_body_overlap`) or pin stroke (`field_own_pin_overlap`). \
             A wire passing over a pin's tip mid-run without a junction dot is not reported as \
             `wire_pin_overlap` (KiCad 10 requires a junction there to connect). \
             Reports any symbol whose embedded \
             geometry could not be resolved and used the origin fallback instead, and in \
             `pin_text_unresolved` any symbol whose pin text could not be measured. \
             `field_own_overlap_unresolved` identifies incomplete own-field checks, and \
             `notes_unresolved` the notes and text boxes that could not be measured. \
             Labels and pin text are placed at the owning project's text offset and label size \
             ratios; `text_ratios` gives them, with `source` `assumed_defaults` when the \
             project could not be determined or read.",
        json!({ "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "tolerance": {
                        "type": "number",
                        "description": "Coordinate tolerance in mm for label collisions and the origin fallback when library geometry is unavailable",
                        "default": 0.5
                    }
                },
                "required": ["schematic"] }),
        |args, ctx| async move { handle_check_overlaps(args, ctx).await }
    )
}

pub(super) fn compare_tool_def<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "compare_schematic_layout",
        "Score a saved schematic sheet, optionally comparing it with a saved baseline. \
         Counts undotted wire crossings and wire-to-symbol clearance violations below 0.381 mm, \
         and lists up to 50 of each in `wire_hazard_locations`: position and wires of a crossing, \
         wire and symbol of a clearance violation (null when bounds_unresolved is not empty). \
         Counts wires crossing visible Reference or Value text on ordinary symbols \
         and wires crossing drawn pin names or numbers. \
         Before ranking layout changes, check pin connectivity, which bus sheet pins \
         and bus labels the drawn buses join, primary net names, \
         scoped aliases, symbol identity, saved PCB/BOM fields and flags (including \
         variants and child-sheet instances), embedded library identity, jumpers, \
         fields (including Description, ki_keywords, and ki_fp_filters), units, and \
         pins, and selected pin functions and electrical types. \
         Refuse different schematic format versions when symbols are retained. \
         Accept unplaced pin edits or unused secondary-alias unit names only \
         when the saved definitions prove unchanged export metadata. \
         Compare saved rule-area flags, Component Classes, and inputs to exported text \
         expressions. Refuse changes that could affect unresolved exports or Netclass assignments. \
         Unchanged literal ${KIPRJMOD}/ paths can compare when both revisions prove the same \
         saved project and text-variable context. \
         Both sheets are measured at the text ratios in text_ratios, from the project that \
         owns schematic. \
         Use verdict for decisions; reasons are human-readable diagnostics. \
         No writes, editor access, or ERC.",
        json!({ "type": "object",
            "properties": {
                "schematic": { "type": "string", "description": "Path to the saved .kicad_sch sheet" },
                "baseline": { "type": ["string", "null"], "description": "Path to an earlier saved copy of the same sheet" },
                "removed_power_symbol_uuids": {
                    "type": ["array", "null"],
                    "items": { "type": "string" },
                    "description": "UUIDs of power symbols intentionally removed from the baseline"
                }
            },
            "required": ["schematic"] }),
        |args, ctx| async move { handle_compare_schematic_layout(args, ctx).await }
    )
}

#[cfg(test)]
#[path = "sch_overlap_tests.rs"]
mod overlap_tests;

#[cfg(test)]
#[path = "wire_over_pin_tests.rs"]
mod wire_over_pin_tests;

#[cfg(test)]
#[path = "wire_pin_text_tests.rs"]
mod wire_pin_text_tests;

#[cfg(test)]
async fn request(
    handler: &crate::mcp::handler::McpHandler,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1, "method": method, "params": params
        }))
        .await
        .unwrap()
        .result
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ServerConfig;

    async fn assert_readability_route(name: &str) {
        let handler = crate::test_handler(ServerConfig::default()).await.unwrap();
        handler
            .context()
            .router
            .load("sch_analysis")
            .await
            .expect("sch_analysis registered");
        let call = json!({"name": name, "arguments": {}});
        let result = request(&handler, "tools/call", call.clone()).await;
        assert_eq!(result["isError"], true);
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["kind"], "toolset_not_loaded", "{body}");
        assert_eq!(body["error"]["toolset"], "sch_readability", "{body}");
        handler
            .context()
            .router
            .load("sch_readability")
            .await
            .expect("sch_readability registered");
        let loaded = request(&handler, "tools/list", json!({})).await;
        assert!(
            loaded["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == name)
        );
    }

    #[tokio::test]
    async fn overlap_recovery_names_the_new_toolset() {
        assert!(
            crate::tools::sch_analysis::tools::<crate::tools::Standalone>()
                .iter()
                .all(|tool| tool.name != "check_schematic_overlaps")
        );
        assert_readability_route("check_schematic_overlaps").await;
    }

    #[tokio::test]
    async fn connector_signals_belong_to_readability() {
        assert_readability_route("check_connector_pin_signals").await;
    }

    #[tokio::test]
    async fn comparison_belongs_to_readability() {
        assert_readability_route("compare_schematic_layout").await;
    }

    #[tokio::test]
    async fn pin_contacts_belong_to_readability() {
        assert_readability_route("find_pin_contacts").await;
    }

    #[tokio::test]
    async fn wire_runs_belong_to_readability() {
        assert_readability_route("check_schematic_wire_runs").await;
    }

    #[tokio::test]
    async fn cleanup_belongs_to_readability() {
        assert!(
            crate::tools::sch_analysis::tools::<crate::tools::Standalone>()
                .iter()
                .all(|tool| tool.name != "plan_schematic_cleanup")
        );
        assert_readability_route("plan_schematic_cleanup").await;
    }

    #[tokio::test]
    async fn page_fit_belongs_to_readability() {
        assert_readability_route("check_schematic_page_fit").await;
    }

    #[tokio::test]
    async fn block_placement_belongs_only_to_readability() {
        assert!(
            crate::tools::sch_analysis::tools::<crate::tools::Standalone>()
                .iter()
                .all(|tool| tool.name != "preview_block_placement")
        );
        assert_readability_route("preview_block_placement").await;
    }

    #[tokio::test]
    async fn block_order_belongs_to_readability() {
        assert_readability_route("preview_block_order").await;
    }

    #[tokio::test]
    async fn split_plan_belongs_to_readability() {
        assert_readability_route("plan_schematic_split").await;
    }

    #[tokio::test]
    async fn placement_check_belongs_to_readability() {
        assert_readability_route("check_placement").await;
    }

    #[tokio::test]
    async fn wire_label_exchange_belongs_to_readability() {
        assert_readability_route("exchange_schematic_wires_and_labels").await;
    }

    #[tokio::test]
    async fn field_placement_belongs_to_readability() {
        assert!(
            crate::tools::sch_components::tools::<crate::tools::Standalone>()
                .iter()
                .all(|tool| tool.name != "autoplace_schematic_fields")
        );
        assert_readability_route("autoplace_schematic_fields").await;
    }
}
