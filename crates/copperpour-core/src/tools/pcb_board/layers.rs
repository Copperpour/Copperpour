//! Stackup, layer list, and active-layer tools, plus layer argument parsing.

use super::common::{close_of_block, entry_indent};
use super::write_gate::write_board_edits;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::board_source::{self, BoardSource};
use crate::tools::{get_path, invalid_arg, require_str, ToolContext};
use copperpour_ipc::builders;
use copperpour_sexp::{
    parser::parse_sexp,
    writer::{read_consistent, SexpEdit},
};
use serde_json::json;

enum SavedStackupError {
    Io(std::io::Error),
    Malformed(String),
}

impl std::fmt::Display for SavedStackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Malformed(reason) => write!(f, "{reason}"),
        }
    }
}

/// The stackup as the saved board file declares it, or why it could not be
/// read. A live answer still wants this: KiCad's IPC API reports which layers
/// are enabled and what each is called, but not a layer's `signal`/`power`/
/// `user` type, which stays file-backed and is reported as such.
fn saved_stackup(
    board_path: &std::path::Path,
) -> Result<Vec<copperpour_sexp::layers::Layer>, SavedStackupError> {
    let content = std::fs::read_to_string(board_path).map_err(SavedStackupError::Io)?;
    let tree = parse_sexp(&content).map_err(|e| SavedStackupError::Malformed(format!("{e}")))?;
    if tree.find("layers").is_none() {
        return Err(SavedStackupError::Malformed(
            "no (layers) section in the board file".to_string(),
        ));
    }
    Ok(copperpour_sexp::layers::layers(&tree))
}

/// One reported layer. `on_file` is the matching `(layers …)` entry, which
/// carries the saved ordinal id, type, and user name. A layer that the saved
/// board does not carry has `null` in these fields.
fn layer_json(
    name: &str,
    display_name: &str,
    display_name_source: &str,
    on_file: Option<&copperpour_sexp::layers::Layer>,
) -> serde_json::Value {
    json!({
        "id": on_file.map(|saved| saved.id),
        "name": name,
        "display_name": display_name,
        "display_name_source": display_name_source,
        "type": on_file.map(|saved| saved.kind.clone()),
        "user_name": on_file.and_then(|saved| saved.user_name.clone()),
        "copper": copperpour_sexp::layers::is_copper_name(name),
    })
}

/// The `get_layer_list` payload. One builder, so the response shape cannot
/// depend on which board source answered.
fn layer_list_body(
    layers: Vec<serde_json::Value>,
    copper_layer_count: usize,
    sources: serde_json::Value,
    evidence: serde_json::Value,
    note: Option<String>,
) -> CallToolResult {
    let mut body = json!({
        "count": layers.len(),
        "copper_layer_count": copper_layer_count,
        "layers": layers,
    });
    board_source::provenance(&mut body, sources, evidence);
    if let Some(note) = note {
        body["file_backed_fields_note"] = json!(note);
    }
    CallToolResult::json(&body)
}

/// The saved stackup, reported as itself.
fn saved_layer_list(
    board_path: &std::path::Path,
    why: &board_source::SavedBoard,
) -> CallToolResult {
    let stack = match saved_stackup(board_path) {
        Ok(stack) => stack,
        Err(error) => {
            let reason = error.to_string();
            let kind = match &error {
                SavedStackupError::Io(io_err) if io_err.kind() == std::io::ErrorKind::NotFound => {
                    ToolErrorKind::file_not_found(board_path)
                }
                SavedStackupError::Io(_) => ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                SavedStackupError::Malformed(_) => ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
            };
            return CallToolResult::error_kind(
                kind,
                format!(
                    "The layer list could not be read from '{}': {reason}.",
                    board_path.display()
                ),
            );
        }
    };
    let layers: Vec<serde_json::Value> = stack
        .iter()
        .map(|layer| {
            let display_name = layer.user_name.as_deref().unwrap_or(&layer.name);
            layer_json(
                &layer.name,
                display_name,
                board_source::FROM_SAVED_BOARD,
                Some(layer),
            )
        })
        .collect();
    layer_list_body(
        layers,
        copperpour_sexp::layers::copper(&stack).len(),
        json!({
            "enabled_layers": board_source::FROM_SAVED_BOARD,
            "layer_ids": board_source::FROM_SAVED_BOARD,
            "layer_names": board_source::FROM_SAVED_BOARD,
            "layer_user_names": board_source::FROM_SAVED_BOARD,
            "layer_types": board_source::FROM_SAVED_BOARD,
            "copper_layer_count": board_source::FROM_DERIVED,
        }),
        why.evidence(),
        None,
    )
}

pub(super) async fn handle_get_layer_list(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    let observation = board_source::read_board(
        ctx,
        &board_path,
        source,
        "layer list",
        |client, document| client.get_enabled_layers_with_names_in(document),
    )
    .await?;

    // Read the file only once an answer is going to be built from it. A
    // refusal never touches it, and parsing a board to reach the `(layers …)`
    // block near its top means reading every footprint, track and zone below.
    let enabled = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Saved(why) => return Ok(saved_layer_list(&board_path, &why)),
        board_source::BoardRead::Live(enabled) => enabled,
    };

    // KiCad names the enabled set by its own layer enum, which is not the
    // ordinal the file writes, so the file's entry is joined by canonical name
    // rather than by id.
    let saved = saved_stackup(&board_path);
    let stack = saved.as_deref().unwrap_or(&[]);
    let layer_names_source = if enabled
        .layers
        .iter()
        .all(|layer| layer.display_name.is_some())
    {
        board_source::FROM_IPC
    } else {
        "per_layer"
    };
    let layers: Vec<serde_json::Value> = enabled
        .layers
        .iter()
        .map(|layer| {
            let (display_name, source) = layer
                .display_name
                .as_deref()
                .map_or((layer.name.as_str(), board_source::FROM_DERIVED), |name| {
                    (name, board_source::FROM_IPC)
                });
            layer_json(
                &layer.name,
                display_name,
                source,
                stack.iter().find(|saved| saved.name == layer.name),
            )
        })
        .collect();
    let file_backed = if saved.is_ok() {
        board_source::FROM_SAVED_BOARD
    } else {
        board_source::FROM_UNAVAILABLE
    };
    Ok(layer_list_body(
        layers,
        enabled.copper_layer_count as usize,
        json!({
            "enabled_layers": board_source::FROM_IPC,
            "layer_ids": file_backed,
            "layer_names": layer_names_source,
            "layer_user_names": file_backed,
            "layer_types": file_backed,
            "copper_layer_count": board_source::FROM_IPC,
        }),
        board_source::live_evidence(),
        saved.err().map(|reason| {
            format!(
                "The saved board file could not be read ({reason}), so the layer id, type and \
                 saved user name are null."
            )
        }),
    ))
}

pub(super) async fn handle_add_layer(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let layer_name = match require_str(args, "layer_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    // Fail closed on a name KiCad does not define. The layer set is closed, and
    // a board carrying an unknown name does not open at all — so writing one
    // returns success and hands back a file the user cannot load. Verified
    // against KiCAD 10: `(53 "User.8" user)` loads, `(53 "TestLayer" user)` is
    // refused with "Failed to load board". A canonical name has the id KiCad
    // gives it, which is the one written.
    let Some(new_id) = copperpour_sexp::layers::kicad_id(&layer_name) else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_name".to_string(),
                reason: format!("'{layer_name}' is not a canonical KiCad layer name"),
            },
            format!(
                "'{layer_name}' is not a KiCAD layer name, and a board containing one \
                 cannot be opened. Names are fixed: F.Cu, B.Cu, In1.Cu..In30.Cu, \
                 User.1..User.45, and the technical layers (Edge.Cuts, F.Mask, …). \
                 To give a layer your own label, add the canonical layer and set its \
                 user name — `(53 \"User.8\" user \"{layer_name}\")`."
            ),
        ));
    };

    // KiCad loads `Rescue` and drops it at the next save: `formatBoardLayers`
    // writes the copper stack and `LSET::TechAndUserUIOrder()`, which lacks it.
    if layer_name == "Rescue" {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_name".to_string(),
                reason: "KiCad does not keep the Rescue layer".to_string(),
            },
            "KiCad loads a board's Rescue layer but drops it at its next save. \
             Nothing was written."
                .to_string(),
        ));
    }

    // The types KiCad 10 writes for the layer (`formatBoardLayers`): a copper
    // type on copper, `user`, `front` or `back` on `User.<n>`, and `user` on
    // the rest. The first is the default.
    let layer_types: &[&str] = if copperpour_sexp::layers::is_copper_name(&layer_name) {
        &["signal", "power", "mixed", "jumper"]
    } else if layer_name.starts_with("User.") {
        &["user", "front", "back"]
    } else {
        &["user"]
    };
    let layer_type = args["layer_type"].as_str().unwrap_or(layer_types[0]);
    if !layer_types.contains(&layer_type) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_type".to_string(),
                reason: format!("KiCad does not give {layer_name} the type '{layer_type}'"),
            },
            format!(
                "KiCad does not give {layer_name} the type '{layer_type}'; it takes one of \
                 {}. Nothing was written.",
                layer_types.join(", ")
            ),
        ));
    }

    let content = read_consistent(&board_path)?;

    // Find the (layers ...) block and insert before its closing paren
    let layers_pos = match content.find("(layers") {
        Some(p) => p,
        None => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: "No (layers) section found".to_string(),
                },
                "No (layers) section found".to_string(),
            ))
        }
    };

    // Close of the layers block, by paren balance. The previous probe looked for
    // a literal "\n  )", which a tab-indented KiCad 10 file never contains; the
    // fallback then found the first ')' in the block — the close of the *first
    // layer entry* — and the new layer was written inside it.
    let close = match close_of_block(&content, layers_pos) {
        Some(p) => p,
        None => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: "Unbalanced (layers) block; refusing to write".to_string(),
                },
                "Unbalanced (layers) block; refusing to write".to_string(),
            ))
        }
    };

    // A layer the table already has is refused, not written a second time.
    let tree = match parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => {
            let reason = error.to_string();
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                reason,
            ));
        }
    };
    if copperpour_sexp::layers::layers(&tree)
        .iter()
        .any(|layer| layer.name == layer_name)
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_name".to_string(),
                reason: format!("'{layer_name}' is already in the board's layer table"),
            },
            format!("'{layer_name}' is already in the board's layer table. Nothing was written."),
        ));
    }
    // Insert after the last entry rather than immediately before the close, so
    // the newline and indent that already sit in front of `)` stay in front of
    // it and the block keeps KiCad's own layout.
    let insert_pos = content[..close].trim_end().len();

    // Match whatever the file already indents entries with, rather than
    // hardcoding spaces into a file that may be tab-indented.
    let indent = entry_indent(&content, layers_pos).unwrap_or_else(|| "    ".to_string());
    let new_layer = format!("\n{indent}({new_id} \"{layer_name}\" {layer_type})");
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_layer",
        content,
        vec![SexpEdit::insert(insert_pos, new_layer)],
    )? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "added_layer": layer_name, "id": new_id, "type": layer_type
    })))
}

pub(super) async fn handle_set_active_layer(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let layer = match require_str(args, "layer") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    Ok(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::UnsupportedCapability {
            capability: "set_active_layer".to_string(),
            kicad_version: None,
        },
        format!(
            "Cannot set active layer '{layer}' for '{}': active layer is editor-session state, and the bundled stable KiCad IPC protocol does not expose a supported mutation or readback. The board file was not changed.",
            board_path.display()
        ),
    ))
}

/// Read `layer` (required when there is no `default`), refusing a name KiCad
/// has no board layer for before the IPC or file path runs (#844). KiCad 10
/// does not validate an item's layer, and answered `BL_UNDEFINED` in footprint
/// graphics with a crash (#237); it also refuses to load a board whose items
/// name an undefined layer.
///
/// Returns the canonical name: KiCad refuses to load an item named by its
/// display name, such as `F.Silkscreen` (#99). A layer number KiCad never
/// writes (`In01.Cu`, `In+1.Cu`) is refused, not read as `In1.Cu`.
pub(super) fn board_layer_arg(
    args: &serde_json::Value,
    default: Option<&str>,
) -> Result<String, CallToolResult> {
    let layer = layer_arg(args, default)?;
    match builders::layer_name(builders::layer_from_name(layer)) {
        // Only the fixed layers have display names; a numbered one must be
        // spelled exactly.
        Some(canonical)
            if canonical == layer
                || !(canonical.starts_with("In") || canonical.starts_with("User.")) =>
        {
            Ok(canonical.to_string())
        }
        _ => Err(invalid_arg(
            "layer",
            &format!(
                "'{layer}' is not a KiCad board layer; use one such as F.Cu, B.Cu, \
                 In1.Cu..In30.Cu, F.SilkS, B.SilkS, Edge.Cuts or User.1..User.45"
            ),
        )),
    }
}

/// `layer`, or `default` when it is absent; required when there is none.
fn layer_arg<'a>(
    args: &'a serde_json::Value,
    default: Option<&'a str>,
) -> Result<&'a str, CallToolResult> {
    match default {
        Some(default) if args["layer"].is_null() => Ok(default),
        _ => require_str(args, "layer"),
    }
}

/// As [`board_layer_arg`], for a track: only copper, spelled as KiCad writes
/// it (#205). Copper has no display names, so `In01.Cu` is refused, and the
/// refusal names the layer the caller sent.
pub(in crate::tools) fn copper_layer_arg(
    args: &serde_json::Value,
    default: Option<&str>,
) -> Result<String, CallToolResult> {
    let layer = layer_arg(args, default)?;
    if copperpour_sexp::layers::is_copper_name(layer)
        && builders::layer_name(builders::layer_from_name(layer)) == Some(layer)
    {
        Ok(layer.to_string())
    } else {
        Err(invalid_arg(
            "layer",
            &format!("'{layer}' is not a KiCad copper layer; use F.Cu, B.Cu or In1.Cu..In30.Cu"),
        ))
    }
}
