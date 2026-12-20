//! `add_net` and `get_nets_list` — the board's net table.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{
    BoardBinding, ToolContext, get_path, require_str, with_bound_board_ipc_classified,
};
use anyhow::Context;
use copperpour_sexp::writer::{SexpEdit, apply_edits, escape_string, write_atomic_if_unchanged};
use serde_json::json;

pub(super) async fn handle_add_net(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let content = std::fs::read_to_string(&board_path)?;
    let tree = copperpour_sexp::parse_sexp(&content)?;

    if board_is_kicad_10(&tree) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: "legacy_top_level_net_table".to_string(),
                kicad_version: Some("10".to_string()),
            },
            format!(
                "Cannot add net '{net_name}' to this board: it is in the KiCad 10 format, which has \
             no top-level net table. A net exists only by being named on an item — \
             (net \"{net_name}\") on a pad, segment, via or zone — so there is nothing for a \
             file-level insert to add, and appending a net node would report success while \
             KiCad discarded it on load. Create the net by naming it on copper instead: \
             route_trace / add_via / add_copper_pour take a net_name, as does assigning a pad \
             in KiCad. get_nets_list reads the live net list over IPC."
            ),
        ));
    }

    // Pre-KiCad-10: the top-level table is real, so an insert is meaningful.
    // The next id is one past the highest in use — not the number of "(net "
    // occurrences in the file, which counted every reference on every pad,
    // segment and zone and so collided with existing ids almost immediately.
    let declarations = tree
        .children()
        .into_iter()
        .flatten()
        .filter(|node| node.head() == Some("net"));
    let mut highest_id = 0_i64;
    for declaration in declarations {
        let Some(id) =
            copperpour_sexp::net::net_id(declaration).and_then(|value| value.parse::<i64>().ok())
        else {
            continue;
        };
        highest_id = highest_id.max(id);
        if copperpour_sexp::net::net_name(declaration) == Some(net_name.as_str()) {
            return Ok(CallToolResult::json(&json!({
                "net_id": id,
                "net_name": net_name,
                "created": false
            })));
        }
    }
    let net_id = highest_id.checked_add(1).context("net ID overflow")?;
    let escaped_name = escape_string(&net_name);
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    // Insert before the last closing paren
    let close_pos = content.rfind(')').unwrap_or(content.len());
    let prefix = if content[..close_pos].ends_with(eol) {
        ""
    } else {
        eol
    };
    let net_sexp = format!("{prefix}\t(net {net_id} \"{escaped_name}\"){eol}");
    let new_content = apply_edits(content.clone(), vec![SexpEdit::insert(close_pos, net_sexp)]);
    write_atomic_if_unchanged(&board_path, &content, &new_content)?;

    Ok(CallToolResult::json(
        &json!({ "net_id": net_id, "net_name": net_name, "created": true }),
    ))
}

/// Whether a board is in the KiCad 10 format, where nets are implicit.
///
/// The detection (shape first, version fallback) moved to
/// [`copperpour_sexp::net::names_nets_in_place`] so the write side (#192) shares
/// it; this wrapper keeps the call sites readable.
fn board_is_kicad_10(tree: &copperpour_sexp::SexpNode) -> bool {
    copperpour_sexp::net::names_nets_in_place(tree)
}

pub(super) async fn handle_get_nets_list(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let nets = match with_bound_board_ipc_classified(ctx, &board_path, |client, document| {
        client.get_nets_in(document)
    })
    .await?
    {
        Ok(BoardBinding::Bound(nets)) => nets,
        Err(copperpour_ipc::IpcFailure::Target { error, .. }) => {
            return Ok(crate::tools::ipc_target_error_result(&error));
        }
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(copperpour_ipc::IpcFailure::Uncertain(message)) => {
            return Ok(crate::tools::ipc_uncertain_result(&message));
        }
        Err(copperpour_ipc::IpcFailure::Recovered(message)) => {
            return Ok(crate::tools::ipc_recovered_result(&message));
        }
        Err(failure) => {
            let recovery = crate::tools::ipc_recovery::for_ipc_failure(&failure);
            let message = format!(
                "Could not read the live net list for '{}': {}. No saved-file or empty-list substitute was used.",
                board_path.display(),
                failure.message()
            );
            return Ok(CallToolResult::error_kind_with_recovery(
                ToolErrorKind::EditorUnavailable {
                    editor: "pcb".to_string(),
                    reason: message.clone(),
                },
                message,
                recovery,
            ));
        }
    };
    let items: Vec<serde_json::Value> = nets
        .iter()
        .map(|n| json!({ "name": n.name, "netcode": n.netcode }))
        .collect();
    let mut body = json!({ "count": items.len(), "nets": items });
    crate::tools::board_source::provenance(
        &mut body,
        json!({ "nets": crate::tools::board_source::FROM_IPC }),
        crate::tools::board_source::live_evidence(),
    );
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "tests/add_net_format_tests.rs"]
mod add_net_format_tests;
