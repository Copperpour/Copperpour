//! `expand_copper_layers`: add inner copper layers to the board open in KiCad
//! through KiCad's own `SetBoardEnabledLayers` (#80).
//!
//! KiCad deletes the items on every layer that command leaves out, and records
//! no undo step. The tool therefore only adds layers, and sends back every
//! layer KiCad reported as enabled.

use super::pcb_routing_items::{Refusal, read_first, serve};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{BoardAccess, ToolContext, ToolDef, invalid_arg, opt_bool_flag, opt_u32};
use copperpour_ipc::IpcEnabledLayers;
use copperpour_ipc::builders::try_layer_from_name;
use copperpour_ipc::client::{ApiStatusError, KiCadIpcClient};
use copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

const OPERATION: &str = "expand_copper_layers";

const NOTE: &str = "The board is not saved, and KiCad records no undo step for this change. \
     KiCad 10 does not mark the board as modified either, so it can close without asking to save: \
     save the board in KiCad to keep the layers. The physical stackup was not edited, so it \
     still omits the new inner layers; set it with set_board_stackup on the closed board, or in \
     Board Setup, before fabrication.";

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "expand_copper_layers",
        "Add inner copper layers to the board open in KiCad, up to an even total of 32, keeping \
         every enabled layer. Live only, with no file fallback: use add_layer for a board KiCad \
         does not hold open. Dry run by default. expected_copper_layer_count must match the open \
         board, else stale_target. It never removes layers. The layer set is read back after the \
         change; a readback that fails or differs is mutation_outcome_uncertain, so inspect the \
         board with get_layer_list before retrying. KiCad records no undo step and the board is \
         not saved. The physical stackup is not edited and still omits the new inner layers; set \
         it with set_board_stackup on the closed board, or in Board Setup, before fabrication.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string",
                    "description": "Path of the .kicad_pcb KiCad holds open" },
                "copper_layer_count": { "type": "integer", "minimum": 4, "maximum": 32,
                    "multipleOf": 2,
                    "description": "Copper layers the board should have, outer layers included; \
                                    more than expected_copper_layer_count" },
                "expected_copper_layer_count": { "type": "integer", "minimum": 2, "maximum": 30,
                    "multipleOf": 2,
                    "description": "Copper layers the open board has now, as get_layer_list \
                                    reports them in copper_layer_count" },
                "dry_run": { "type": "boolean", "default": true }
            },
            "required": ["board", "copper_layer_count", "expected_copper_layer_count"]
        }),
        |args, ctx| async move { handle_expand_copper_layers(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

async fn handle_expand_copper_layers(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    serve(args, ctx, parse, |client, document, path, request| {
        if request.dry {
            return expand(client, document, path, request);
        }
        // A second call must see the first one's layers, or its own smaller
        // count would delete them. KiCad has no conditional form of the
        // command, so an edit made in KiCad between the read and the write
        // stays possible.
        client.run_exclusive("SetBoardEnabledLayers", |client| {
            expand(client, document, path, request)
        })
    })
    .await
}

#[derive(Debug)]
struct Request {
    count: u32,
    expected: u32,
    dry: bool,
}

fn parse(args: &Value) -> Refusal<Request> {
    let count = layer_count(args, "copper_layer_count")?;
    let expected = layer_count(args, "expected_copper_layer_count")?;
    if count <= expected {
        return Err(invalid_arg(
            "copper_layer_count",
            "must be more than expected_copper_layer_count: this tool only adds layers",
        ));
    }
    let dry = opt_bool_flag(args, "dry_run")?.unwrap_or(true);
    Ok(Request {
        count,
        expected,
        dry,
    })
}

fn layer_count(args: &Value, key: &str) -> Refusal<u32> {
    opt_u32(args, key)?
        .filter(|count| (2..=32).contains(count) && count % 2 == 0)
        .ok_or_else(|| invalid_arg(key, "must be an even number from 2 to 32"))
}

fn ids(enabled: &IpcEnabledLayers) -> BTreeSet<i32> {
    enabled.layers.iter().map(|layer| layer.id).collect()
}

fn expand(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    path: &Path,
    request: Request,
) -> anyhow::Result<CallToolResult> {
    let before = match read_first(OPERATION, client.get_enabled_layers_in(document.clone()))? {
        Ok(before) => before,
        Err(refusal) => return Ok(refusal),
    };
    if before.copper_layer_count != request.expected {
        let reason = format!(
            "the open board has {} copper layers, not the expected {}",
            before.copper_layer_count, request.expected
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: path.display().to_string(),
                reason: reason.clone(),
            },
            format!("No layer was added: {reason}. Read the board again with get_layer_list."),
        ));
    }

    // An N-layer board has In1.Cu to In<N-2>.Cu.
    let added: Vec<String> = (request.expected - 1..=request.count - 2)
        .map(|inner| format!("In{inner}.Cu"))
        .collect();
    let mut wanted = ids(&before);
    for name in &added {
        wanted.insert(try_layer_from_name(name)? as i32);
    }
    if request.dry {
        return Ok(CallToolResult::json(&json!({
            "dry_run": true,
            "previous_copper_layer_count": before.copper_layer_count,
            "copper_layer_count": request.count,
            "changed_count": added.len(),
            "added_layers": added,
            "source": "ipc_plan",
        })));
    }

    let kept: Vec<i32> = before.layers.iter().map(|layer| layer.id).collect();
    if let Err(error) = client.set_enabled_layers_in(document.clone(), request.count, &kept) {
        if ApiStatusError::from_error(&error).is_some_and(ApiStatusError::is_unsupported) {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::UnsupportedCapability {
                    capability: OPERATION.to_string(),
                    kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
                },
                "The running KiCad does not handle SetBoardEnabledLayers, so no layer was added. \
                 Set the copper layer count in Board Setup.",
            ));
        }
        return Err(error);
    }

    let after = match client.get_enabled_layers_in(document.clone()) {
        Ok(after) => after,
        Err(error) => {
            return Ok(uncertain(
                path,
                format!("the layers could not be read back: {error:#}"),
            ));
        }
    };
    let names = |of: &IpcEnabledLayers| -> Vec<String> {
        of.layers.iter().map(|layer| layer.name.clone()).collect()
    };
    if (after.copper_layer_count, ids(&after)) != (request.count, wanted) {
        return Ok(uncertain(
            path,
            format!(
                "the board reads back with {} copper layers, not {}, or with other layers than \
                 before plus {}; enabled now: {}",
                after.copper_layer_count,
                request.count,
                added.join(", "),
                names(&after).join(", ")
            ),
        ));
    }
    let held = ids(&before);
    let observed: Vec<&str> = after
        .layers
        .iter()
        .filter(|layer| !held.contains(&layer.id))
        .map(|layer| layer.name.as_str())
        .collect();
    Ok(CallToolResult::json(&json!({
        "dry_run": false,
        "previous_copper_layer_count": before.copper_layer_count,
        "copper_layer_count": after.copper_layer_count,
        "changed_count": observed.len(),
        "added_layers": observed,
        "enabled_layers": names(&after),
        "source": "ipc_readback",
        "saved": false,
        "note": NOTE,
    })))
}

/// KiCad accepted the change, but the board does not prove it.
fn uncertain(path: &Path, reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: OPERATION.to_string(),
            path: path.display().to_string(),
            reason: reason.clone(),
        },
        format!(
            "KiCad accepted the layer change for '{}', but {reason}. Some or all of it may be \
             applied. Inspect the open board with get_layer_list (board_source: \"live\") before \
             retrying.",
            path.display()
        ),
    )
}

#[cfg(test)]
#[path = "pcb_copper_layers_tests.rs"]
mod tests;
