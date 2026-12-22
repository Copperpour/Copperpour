//! Stackup, layer list, and active-layer tools, plus layer argument parsing.

use super::common::{close_of_block, entry_indent};
use super::write_gate::{FILE_ONLY_EDIT_WARNING, refuse_if_board_open_in_kicad, write_board_edits};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source::{self, BoardSource};
use crate::tools::{
    BoardAccess, ContextFlavor, ToolContext, ToolDef, get_path, invalid_arg,
    mutation_outcome_uncertain, read_file_or_refusal, replace_if_unchanged, require_str,
    require_str_list,
};
use anyhow::Context;
use copperpour_ipc::builders;
use copperpour_sexp::{
    layers::{Layer, is_copper_name, kicad_id, table_layers},
    parser::parse_sexp,
    writer::{
        SexpEdit, apply_edits, edits_as_written_into, find_direct_child_blocks, quote_string,
        read_consistent,
    },
};
use serde_json::json;
use std::collections::BTreeSet;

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
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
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

/// One layer an `add_layer` call writes.
struct NewLayer {
    name: String,
    id: i32,
    layer_type: String,
}

impl NewLayer {
    /// The table entry, as KiCad 10 writes it (`formatBoardLayers`).
    fn entry(&self) -> String {
        format!("({} \"{}\" {})", self.id, self.name, self.layer_type)
    }

    fn is_copper(&self) -> bool {
        is_copper_name(&self.name)
    }
}

pub(super) async fn handle_add_layer(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let (field, names) = match requested_layer_names(args) {
        Ok(requested) => requested,
        Err(refusal) => return Ok(refusal),
    };
    let mut new_layers = Vec::with_capacity(names.len());
    for name in names {
        match new_layer(args, field, name) {
            Ok(layer) => new_layers.push(layer),
            Err(refusal) => return Ok(refusal),
        }
    }

    let content = read_consistent(&board_path)?;

    // KiCad 10 creates new projects with a minimal `(kicad_pcb ...)` stub that
    // has no `(layers ...)` section until first save. Treat a missing section
    // on a valid board as KiCad's default 2-layer table (#1742).
    let (working, layers_pos, synthesized_layers) = match content.find("(layers") {
        Some(p) => (content.clone(), p, false),
        None => {
            let parsed = match parse_sexp(&content) {
                Ok(parsed) => parsed,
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
            if parsed.head() != Some("kicad_pcb") {
                let reason = "File is not a KiCad PCB board".to_string();
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile {
                        path: board_path.display().to_string(),
                        reason: reason.clone(),
                    },
                    reason,
                ));
            }
            let Some(with_layers) = copperpour_sexp::layers::insert_default_layers_block(&content)
            else {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile {
                        path: board_path.display().to_string(),
                        reason: "Unbalanced (kicad_pcb) block; refusing to write".to_string(),
                    },
                    "Unbalanced (kicad_pcb) block; refusing to write".to_string(),
                ));
            };
            let pos = with_layers
                .find("(layers")
                .expect("inserted default layers block contains (layers");
            (with_layers, pos, true)
        }
    };

    // Close of the layers block, by paren balance. The previous probe looked for
    // a literal "\n  )", which a tab-indented KiCad 10 file never contains; the
    // fallback then found the first ')' in the block — the close of the *first
    // layer entry* — and the new layer was written inside it.
    let close = match close_of_block(&working, layers_pos) {
        Some(p) => p,
        None => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: "Unbalanced (layers) block; refusing to write".to_string(),
                },
                "Unbalanced (layers) block; refusing to write".to_string(),
            ));
        }
    };

    // A layer the table already has is refused, not written a second time.
    let tree = match parse_sexp(&working) {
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
    let table = copperpour_sexp::layers::layers(&tree);
    if let Some(present) = new_layers
        .iter()
        .find(|new| table.iter().any(|layer| layer.name == new.name))
    {
        let name = &present.name;
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.to_string(),
                reason: format!("'{name}' is already in the board's layer table"),
            },
            format!("'{name}' is already in the board's layer table. Nothing was written."),
        ));
    }

    let edit = if new_layers.iter().any(NewLayer::is_copper) {
        // A copper layer the table names twice is refused rather than moved.
        // Past the copper run KiCad enables a repeated entry by name once more
        // (`parseLayers`), but `copper_run_edit` would move both entries into
        // the run, where KiCad counts each, so the count checked here would not
        // be the count written. A repeat already in the run is counted there
        // too, and KiCad saves the layer once, into a file with one copper
        // layer fewer than it loaded.
        if let Some(name) = repeated_copper_name(&table) {
            let reason = format!("the (layers) table names '{name}' twice");
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "{reason}; refusing to write. Remove the repeated entry from the board's \
                     (layers) table, then add the layers again."
                ),
            ));
        }
        let layer_type = args["layer_type"].as_str();
        if let Err(refusal) = check_copper_result(field, layer_type, &table, &new_layers) {
            return Ok(refusal);
        }
        let edit = match copper_run_edit(&working, layers_pos, close, &new_layers) {
            Ok(edit) => edit,
            Err(reason) => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile {
                        path: board_path.display().to_string(),
                        reason: reason.clone(),
                    },
                    format!("{reason}; refusing to write"),
                ));
            }
        };
        // The checks above look at the table and the names asked for; this one
        // looks at the text that would be written, the way KiCad reads it, so
        // a gap between what was checked and what is written is refused here.
        let added = new_layers
            .iter()
            .map(|layer| layer.name.as_str())
            .collect::<Vec<_>>();
        if let Err(reason) =
            check_written_copper(&apply_edits(working.clone(), vec![edit.clone()]), &added)
        {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "add_layer".to_string(),
                    reasons: vec![reason.clone()],
                },
                format!("{reason}. Nothing was written."),
            ));
        }
        edit
    } else {
        // Insert after the last entry rather than immediately before the close, so
        // the newline and indent that already sit in front of `)` stay in front of
        // it and the block keeps KiCad's own layout.
        let insert_pos = working[..close].trim_end().len();

        // Match whatever the file already indents entries with, rather than
        // hardcoding spaces into a file that may be tab-indented.
        let indent = entry_indent(&working, layers_pos).unwrap_or_else(|| "    ".to_string());
        let text = new_layers
            .iter()
            .map(|layer| format!("\n{indent}{}", layer.entry()))
            .collect::<String>();
        SexpEdit::insert(insert_pos, text)
    };
    if synthesized_layers {
        let edits = edits_as_written_into(vec![edit], &working);
        let next = apply_edits(working, edits);
        if let Some(conflict) =
            replace_if_unchanged(&board_path, "board", "add_layer", &content, next)?
        {
            return Ok(conflict);
        }
    } else if let Some(conflict) = write_board_edits(&board_path, "add_layer", content, vec![edit])?
    {
        return Ok(conflict);
    }

    Ok(if field == "layer_name" {
        let layer = &new_layers[0];
        CallToolResult::json(&json!({
            "added_layer": layer.name, "id": layer.id, "type": layer.layer_type
        }))
    } else {
        CallToolResult::json(&json!({
            "added_layers": new_layers
                .iter()
                .map(|layer| json!({"name": layer.name, "id": layer.id, "type": layer.layer_type}))
                .collect::<Vec<_>>()
        }))
    })
}

/// The argument naming the layers, and the names: `layer_name`, or every
/// name of `layer_names`, never both.
fn requested_layer_names(
    args: &serde_json::Value,
) -> Result<(&'static str, Vec<String>), CallToolResult> {
    match (&args["layer_name"], &args["layer_names"]) {
        (serde_json::Value::Null, serde_json::Value::Null) => Err(invalid_arg(
            "layer_name",
            "missing: give layer_name, or layer_names to add several layers in one write",
        )),
        (_, serde_json::Value::Null) => Ok((
            "layer_name",
            vec![require_str(args, "layer_name")?.to_string()],
        )),
        (serde_json::Value::Null, _) => {
            let names = require_str_list(args, "layer_names")?;
            if names.is_empty() {
                return Err(invalid_arg("layer_names", "must name at least one layer"));
            }
            let mut seen = BTreeSet::new();
            if let Some(twice) = names.iter().find(|name| !seen.insert(name.as_str())) {
                return Err(invalid_arg("layer_names", format!("names '{twice}' twice")));
            }
            Ok(("layer_names", names))
        }
        _ => Err(invalid_arg(
            "layer_names",
            "give layer_name or layer_names, not both",
        )),
    }
}

/// The entry for `name`, refused when KiCad would not keep it. `field` is the
/// argument that named it.
fn new_layer(
    args: &serde_json::Value,
    field: &str,
    name: String,
) -> Result<NewLayer, CallToolResult> {
    // Fail closed on a name KiCad does not define. The layer set is closed, and
    // a board carrying an unknown name does not open at all — so writing one
    // returns success and hands back a file the user cannot load. Verified
    // against KiCAD 10: `(53 "User.8" user)` loads, `(53 "TestLayer" user)` is
    // refused with "Failed to load board". A canonical name has the id KiCad
    // gives it, which is the one written.
    let Some(id) = kicad_id(&name) else {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.to_string(),
                reason: format!("'{name}' is not a canonical KiCad layer name"),
            },
            format!(
                "'{name}' is not a KiCAD layer name, and a board containing one \
                 cannot be opened. Names are fixed: F.Cu, B.Cu, In1.Cu..In30.Cu, \
                 User.1..User.45, and the technical layers (Edge.Cuts, F.Mask, …). \
                 To give a layer your own label, add the canonical layer and set its \
                 user name — `(53 \"User.8\" user \"{name}\")`."
            ),
        ));
    };

    // KiCad loads `Rescue` and drops it at the next save: `formatBoardLayers`
    // writes the copper stack and `LSET::TechAndUserUIOrder()`, which lacks it.
    if name == "Rescue" {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.to_string(),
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
    let layer_types: &[&str] = if is_copper_name(&name) {
        &["signal", "power", "mixed", "jumper"]
    } else if name.starts_with("User.") {
        &["user", "front", "back"]
    } else {
        &["user"]
    };
    let layer_type = args["layer_type"].as_str().unwrap_or(layer_types[0]);
    if !layer_types.contains(&layer_type) {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_type".to_string(),
                reason: format!("KiCad does not give {name} the type '{layer_type}'"),
            },
            format!(
                "KiCad does not give {name} the type '{layer_type}'; it takes one of \
                 {}. Nothing was written.",
                layer_types.join(", ")
            ),
        ));
    }
    Ok(NewLayer {
        id,
        layer_type: layer_type.to_string(),
        name,
    })
}

/// KiCad's front-to-back copper order (`LSET::CuStack`): `F.Cu`, `In1.Cu`
/// upwards, then `B.Cu`, which has the id 2 between them.
fn copper_order(name: &str) -> i32 {
    match name {
        "B.Cu" => i32::MAX,
        _ => kicad_id(name).unwrap_or(i32::MAX - 1),
    }
}

/// The copper run of a board `add_layer` is about to write, checked as KiCad
/// 10.0.8 loads it. `parseLayers`
/// (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp`) takes the
/// leading entries of the layer table whose type `LAYER::ParseType`
/// (`pcbnew/board.cpp`) knows - signal, power, mixed, jumper, auxiliary,
/// front, back - as the copper run, whatever their names, and refuses an odd
/// count or one under two; Board Setup keeps only `F.Cu`,
/// `In1.Cu`..`In<N-2>.Cu` and `B.Cu` (see `check_copper_result`). So the run
/// must be exactly the copper-named entries, each with a copper type, each
/// layer once, in the order `formatBoardLayers` writes, the entry after it of
/// a type KiCad does not count, and every layer the call adds must be in the
/// table. Checked on the text, not on names gathered into a set, which would
/// hide a repeated entry.
pub(super) fn check_written_copper(content: &str, added: &[&str]) -> Result<(), String> {
    const COPPER_TYPES: [&str; 4] = ["signal", "power", "mixed", "jumper"];
    const RUN_TYPES: [&str; 7] = [
        "signal",
        "power",
        "mixed",
        "jumper",
        "auxiliary",
        "front",
        "back",
    ];
    let tree = parse_sexp(content)
        .map_err(|error| format!("the board add_layer would write does not parse: {error}"))?;
    let table = copperpour_sexp::layers::layers(&tree);
    if let Some(missing) = added
        .iter()
        .find(|name| !table.iter().any(|layer| layer.name == **name))
    {
        return Err(format!(
            "add_layer would not write {missing} into the board's layer table"
        ));
    }
    let names = table
        .iter()
        .map(|layer| layer.name.as_str())
        .collect::<Vec<_>>();
    let run = names
        .iter()
        .copied()
        .take_while(|name| is_copper_name(name))
        .collect::<Vec<_>>();
    let listed = run.join(", ");
    if let Some(layer) = table[..run.len()]
        .iter()
        .find(|layer| !COPPER_TYPES.contains(&layer.kind.as_str()))
    {
        return Err(format!(
            "add_layer would write {} typed '{}' in the copper run ({listed}); KiCad ends the \
             run there",
            layer.name, layer.kind
        ));
    }
    if let Some(next) = table
        .get(run.len())
        .filter(|layer| RUN_TYPES.contains(&layer.kind.as_str()))
    {
        return Err(format!(
            "add_layer would write {} typed '{}' right after the copper run ({listed}); KiCad \
             counts it in the run",
            next.name, next.kind
        ));
    }
    if let Some(stray) = names[run.len()..].iter().find(|name| is_copper_name(name)) {
        return Err(format!(
            "add_layer would write {stray} after the copper run ({listed}), where KiCad does \
             not count it"
        ));
    }
    if run.len() < 2 || run.len() % 2 == 1 {
        return Err(format!(
            "add_layer would write {} copper {} in the run ({listed}); KiCad loads only an even \
             count of at least two",
            run.len(),
            if run.len() == 1 { "layer" } else { "layers" }
        ));
    }
    let mut seen = BTreeSet::new();
    if let Some(repeated) = run.iter().find(|name| !seen.insert(**name)) {
        return Err(format!(
            "add_layer would write {repeated} twice in the copper run ({listed})"
        ));
    }
    let inner = (1..=run.len() - 2).map(|k| format!("In{k}.Cu"));
    let expected = std::iter::once("F.Cu".to_string())
        .chain(inner)
        .chain(std::iter::once("B.Cu".to_string()))
        .collect::<Vec<_>>();
    if run != expected.iter().map(String::as_str).collect::<Vec<_>>() {
        return Err(format!(
            "add_layer would write the copper run {listed}; KiCad writes {}",
            expected.join(", ")
        ));
    }
    Ok(())
}

/// The first copper layer the table names more than once, if any.
fn repeated_copper_name(table: &[copperpour_sexp::layers::Layer]) -> Option<&str> {
    let mut seen = BTreeSet::new();
    table
        .iter()
        .map(|layer| layer.name.as_str())
        .filter(|name| is_copper_name(name))
        .find(|name| !seen.insert(*name))
}

/// Refuse a call whose copper KiCad would not keep, before anything is written.
///
/// The count must be even. KiCad 10.0.8's `parseLayers`
/// (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp`) counts the
/// leading run of copper entries and refuses an odd one. An entry past that
/// run is read by name and enabled, so a three-layer table loads once; KiCad
/// then saves all three into the run (`formatBoardLayers`), a file it cannot
/// load again: "3 is not a valid layer count" (#1426).
///
/// The inner copper must be `In1.Cu`..`In<N-2>.Cu`. KiCad sets the count from
/// the enabled copper layers (`BOARD_DESIGN_SETTINGS::SetEnabledLayers`), but
/// Board Setup re-enables `LSET::AllCuMask(count)`, which is exactly those,
/// whenever it applies its layers (`PANEL_SETUP_LAYERS::SyncCopperLayers`,
/// `pcbnew/dialogs/panel_setup_layers.cpp`). `In3.Cu` and `In4.Cu` on a board
/// without `In1.Cu` and `In2.Cu` would be swapped for them there.
///
/// Both are checked on the table the call leaves, so a board an older
/// `add_layer` left odd can be repaired by adding the layer it lacks. The
/// call the odd-count refusal suggests repeats the caller's `layer_type`.
fn check_copper_result(
    field: &str,
    layer_type: Option<&str>,
    table: &[copperpour_sexp::layers::Layer],
    new_layers: &[NewLayer],
) -> Result<(), CallToolResult> {
    let copper = table
        .iter()
        .map(|layer| layer.name.as_str())
        .chain(new_layers.iter().map(|layer| layer.name.as_str()))
        .filter(|name| is_copper_name(name))
        .collect::<BTreeSet<_>>();
    let mut ordered = copper.iter().copied().collect::<Vec<_>>();
    ordered.sort_by_key(|name| copper_order(name));
    let ordered = ordered.join(", ");
    let added = new_layers
        .iter()
        .filter(|layer| layer.is_copper())
        .map(|layer| layer.name.as_str())
        .collect::<Vec<_>>()
        .join(" and ");
    let count = copper.len();

    if count % 2 == 1 {
        // The inner layers of the next even stack that the board lacks. With
        // F.Cu, B.Cu and `count - 2` inner layers, exactly one is missing
        // only when every inner layer is already on that stack.
        let missing = (1..count)
            .map(|k| format!("In{k}.Cu"))
            .filter(|name| !copper.contains(name.as_str()))
            .collect::<Vec<_>>();
        let hint = match missing.as_slice() {
            [partner] => {
                let mut names = new_layers
                    .iter()
                    .map(|layer| layer.name.clone())
                    .collect::<Vec<_>>();
                names.push(partner.clone());
                let layer_type = layer_type
                    .map(|layer_type| format!(", layer_type {}", json!(layer_type)))
                    .unwrap_or_default();
                format!(
                    " Add {partner} with it in one call: layer_names {}{layer_type}.",
                    serde_json::to_string(&names).unwrap_or_default()
                )
            }
            _ => String::new(),
        };
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.to_string(),
                reason: format!(
                    "adding {added} would leave {count} copper layers ({ordered}); KiCad \
                     needs an even count"
                ),
            },
            format!(
                "Adding {added} would leave the board {count} copper layers ({ordered}). \
                 KiCad loads only an even copper count, and saves an odd one into a file \
                 it cannot open again.{hint} Nothing was written."
            ),
        ));
    }

    if copperpour_sexp::layers::CopperStack::from_layer_names(copper.iter().copied()).is_err() {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.to_string(),
                reason: format!(
                    "adding {added} would leave copper layers {ordered}, which are not \
                     F.Cu, In1.Cu..In<N-2>.Cu and B.Cu"
                ),
            },
            format!(
                "Adding {added} would leave the copper layers {ordered}. KiCad's Board \
                 Setup keeps only F.Cu, In1.Cu..In<N-2>.Cu and B.Cu enabled, so inner \
                 copper must follow the board's last inner layer without a gap. Nothing \
                 was written."
            ),
        ));
    }
    Ok(())
}

/// The edit that writes the table's copper as one leading run in KiCad's
/// front-to-back order, the existing entries verbatim and the new ones among
/// them, followed by every other entry as it was and the new non-copper ones.
///
/// KiCad counts only that run (`parseLayers`) and writes copper there
/// (`formatBoardLayers`, `pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp`).
/// A copper entry an older `add_layer` appended after the technical layers
/// moves into the run, so that a board it is repaired on has the count KiCad
/// reads: inserting only the new layer before `B.Cu` would leave a run of
/// three.
fn copper_run_edit(
    content: &str,
    layers_pos: usize,
    close: usize,
    new_layers: &[NewLayer],
) -> Result<SexpEdit, String> {
    let body_start = layers_pos + "(layers".len();
    // (whitespace before the entry, the entry, its layer name)
    let mut entries = Vec::new();
    let mut pos = body_start;
    loop {
        let rest = &content[pos..close];
        let start = pos + (rest.len() - rest.trim_start().len());
        if start == close {
            break;
        }
        if !content[start..].starts_with('(') {
            return Err(format!(
                "the (layers) table holds something other than layer entries at byte {start}"
            ));
        }
        let end = close_of_block(content, start)
            .filter(|end| *end < close)
            .ok_or_else(|| format!("unbalanced layer entry at byte {start}"))?
            + 1;
        let text = &content[start..end];
        let name = parse_sexp(&format!("(layers {text})"))
            .ok()
            .and_then(|node| table_layers(&node).into_iter().next())
            .map(|layer| layer.name)
            .ok_or_else(|| format!("cannot read the layer entry {text}"))?;
        entries.push((&content[pos..start], text, name));
        pos = end;
    }
    let tail = &content[pos..close];
    let separator = match entries.first() {
        Some((whitespace, _, _)) if !whitespace.is_empty() => whitespace.to_string(),
        _ => " ".to_string(),
    };

    let mut copper = entries
        .iter()
        .filter(|(_, _, name)| is_copper_name(name))
        .map(|(_, text, name)| (name.clone(), text.to_string()))
        .chain(
            new_layers
                .iter()
                .filter(|layer| layer.is_copper())
                .map(|layer| (layer.name.clone(), layer.entry())),
        )
        .collect::<Vec<_>>();
    copper.sort_by_key(|(name, _)| copper_order(name));

    let mut body = String::new();
    for (_, text) in &copper {
        body.push_str(&separator);
        body.push_str(text);
    }
    for (whitespace, text, _) in entries.iter().filter(|(_, _, name)| !is_copper_name(name)) {
        body.push_str(whitespace);
        body.push_str(text);
    }
    for layer in new_layers.iter().filter(|layer| !layer.is_copper()) {
        body.push_str(&separator);
        body.push_str(&layer.entry());
    }
    body.push_str(tail);
    Ok(SexpEdit::replace(body_start, close, body))
}

const SET_LAYER_NAME: &str = "set_board_layer_name";

/// In `verification`, beside Board Setup's other pages, as `pcb_board` is full.
pub(in crate::tools) fn set_board_layer_name_tool<F: ContextFlavor>() -> ToolDef<F> {
    tool!(
        "set_board_layer_name",
        "Set the user name of a layer the board has, as Board Setup > Board Editor Layers \
         does, in a board KiCad does not hold open: (39 \"User.1\" user \"Fab Drawing\"). \
         Refuses a layer the board does not have and a name another layer shows in KiCad. \
         Giving a layer its own name, such as User.1, writes no user name, as KiCad does; \
         KiCad then shows a technical layer under its standard name (Eco1.User as \
         User.Eco1), so Eco1.User named Eco1.User is refused, or changes nothing if it has \
         no user name. kicad-cli first loads and saves a copy, and nothing is \
         written unless KiCad reads the name back; the written board is read back. KiCad \
         10's IPC API cannot name a layer, so a board open in KiCad is refused.",
        json!({
            "type": "object",
            "properties": {
                "board":     { "type": "string" },
                "layer":     { "type": "string", "description": "KiCad layer name (e.g. 'User.1'); add_layer adds one the board lacks" },
                "user_name": { "type": "string", "minLength": 1, "description": "The name to give it (e.g. 'Fab Drawing')" }
            },
            "required": ["board", "layer", "user_name"]
        }),
        |args, ctx| async move { handle_set_board_layer_name(args, ctx).await }
    )
    .with_board_access(BoardAccess::ClosedBoardOnly)
}

/// Give a layer of the board's `(layers …)` table a user name. KiCad 10's API
/// cannot name a layer, so the board must be closed; kicad-cli first loads and
/// saves a copy, and the written board is read back.
pub(super) async fn handle_set_board_layer_name(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let layer = match require_str(args, "layer") {
        Ok(layer) => layer,
        Err(refusal) => return Ok(refusal),
    };
    let user_name = match require_str(args, "user_name") {
        Ok(user_name) => user_name,
        Err(refusal) => return Ok(refusal),
    };
    // Board Setup: "Layer must have a name." (`PANEL_SETUP_LAYERS::testLayerNames`).
    if user_name.is_empty() {
        return Ok(invalid_arg("user_name", "must not be empty"));
    }
    // KiCad saves the board from memory, which would discard this write.
    if let Some(refusal) = refuse_if_board_open_in_kicad(ctx, &board_path, "layer name").await? {
        return Ok(refusal);
    }

    let action = format!("{SET_LAYER_NAME} wrote nothing to");
    let content = match read_file_or_refusal(&board_path, "Board file", &action)? {
        Ok(content) => content,
        Err(refusal) => return Ok(refusal),
    };
    let refused = |kind: ToolErrorKind, reason: &str| {
        let message = format!("{action} '{}': {reason}", board_path.display());
        CallToolResult::error_kind(kind, message)
    };
    let malformed = |reason: String| {
        let kind = ToolErrorKind::MalformedFile {
            path: board_path.display().to_string(),
            reason: reason.clone(),
        };
        refused(kind, &reason)
    };
    let plan_blocked = |reason: String| {
        let kind = ToolErrorKind::PlanBlocked {
            operation: SET_LAYER_NAME.to_string(),
            reasons: vec![reason.clone()],
        };
        refused(kind, &reason)
    };
    let tree = match parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => return Ok(malformed(error.to_string())),
    };
    if tree.find("layers").is_none() {
        return Ok(malformed(
            "no (layers) section in the board file".to_string(),
        ));
    }
    let table = copperpour_sexp::layers::layers(&tree);
    let Some(current) = table.iter().find(|entry| entry.name == layer) else {
        return Ok(invalid_arg(
            "layer",
            format!("'{layer}' is not in the board's layer table; add it with add_layer first"),
        ));
    };

    // KiCad writes no user name for a layer whose name is its own
    // (`PCB_IO_KICAD_SEXPR::formatBoardLayers`).
    let written = (user_name != layer).then_some(user_name);
    let changed = current.user_name.as_deref() != written;
    let mut body = json!({
        "board": board_path.display().to_string(),
        "layer": layer,
        "user_name": written,
        "previous_user_name": current.user_name,
        "changed": changed,
    });
    if !changed {
        return Ok(CallToolResult::json(&body));
    }
    let Some((start, end)) = table_entry_span(&content, layer) else {
        return Ok(plan_blocked(format!(
            "the {layer} entry of the (layers) table cannot be edited in place. Open and save \
             the board in KiCad 10, or run kicad-cli pcb upgrade --force on it, then retry"
        )));
    };
    let edit = SexpEdit::replace(start, end, layer_entry(current, written));
    let next = apply_edits(content.clone(), vec![edit]);
    let saved = match kicad_save(&ctx.config.kicad_cli, &board_path, &next).await? {
        Ok(saved) => saved,
        Err(reason) => return Ok(plan_blocked(reason)),
    };
    if let Some(reason) = layer_name_mismatch(&saved, layer, written) {
        return Ok(plan_blocked(format!("KiCad's save of a copy {reason}")));
    }
    // Board Setup refuses a name another enabled layer shows, its user name
    // or else KiCad's standard name for it: "Layer name '%s' already in use."
    // (`testLayerNames`). KiCad's save writes each shown name that is not the
    // layer's own as its user name, so they are read off the copy.
    if let Some(other) = layer_showing(&saved, layer, user_name) {
        return Ok(invalid_arg(
            "user_name",
            format!("layer name '{user_name}' is already in use by {other}"),
        ));
    }
    // KiCad may have opened the board while kicad-cli loaded the copy.
    if let Some(refusal) = refuse_if_board_open_in_kicad(ctx, &board_path, "layer name").await? {
        return Ok(refusal);
    }
    if let Some(refusal) =
        replace_if_unchanged(&board_path, "board", SET_LAYER_NAME, &content, next)?
    {
        return Ok(refusal);
    }
    let reason = match read_consistent(&board_path) {
        Ok(text) => layer_name_mismatch(&text, layer, written)
            .map(|reason| format!("the board read back {reason}")),
        Err(error) => Some(format!("the board could not be read back: {error}")),
    };
    if let Some(reason) = reason {
        return Ok(mutation_outcome_uncertain(
            &board_path,
            SET_LAYER_NAME,
            reason,
        ));
    }
    body["readback_verified"] = json!(true);
    body["warning"] = json!(FILE_ONLY_EDIT_WARNING);
    Ok(CallToolResult::json(&body))
}

/// The byte range of `name`'s entry in the board's `(layers …)` table.
fn table_entry_span(content: &str, name: &str) -> Option<(usize, usize)> {
    find_direct_child_blocks(content, "layers")
        .into_iter()
        .find(|&(start, end)| {
            parse_sexp(&format!("(layers {})", &content[start..end]))
                .ok()
                .and_then(|node| table_layers(&node).into_iter().next())
                .is_some_and(|entry| entry.name == name)
        })
}

/// `layer`'s table entry as KiCad 10 writes it (`formatBoardLayers`), under
/// `user_name`.
fn layer_entry(layer: &Layer, user_name: Option<&str>) -> String {
    let user_name = user_name
        .map(|name| format!(" {}", quote_string(name)))
        .unwrap_or_default();
    format!(
        "({} {} {}{user_name})",
        layer.id,
        quote_string(&layer.name),
        layer.kind
    )
}

/// KiCad's save of `next`, loaded and saved by kicad-cli as a copy, or why
/// there is none.
async fn kicad_save(
    cli: &str,
    board: &std::path::Path,
    next: &str,
) -> anyhow::Result<Result<String, String>> {
    let dir = tempfile::tempdir()?;
    let copy = dir
        .path()
        .join(board.file_name().context("the board path names no file")?);
    tokio::fs::write(&copy, next).await?;
    if let Err(error) = crate::tools::cli::resave_board(cli, &copy).await {
        return Ok(Err(format!(
            "kicad-cli could not load and save a copy with this name, so KiCad's reading of it \
             is unknown: {error:#}"
        )));
    }
    Ok(Ok(tokio::fs::read_to_string(&copy).await?))
}

/// The layer of `text`'s table, other than `layer`, that shows `name`: its
/// user name, or else its own.
fn layer_showing(text: &str, layer: &str, name: &str) -> Option<String> {
    let tree = parse_sexp(text).ok()?;
    copperpour_sexp::layers::layers(&tree)
        .into_iter()
        .find(|other| {
            other.name != layer && other.user_name.as_deref().unwrap_or(&other.name) == name
        })
        .map(|other| other.name)
}

/// Why `text`'s layer table does not give `layer` the user name `user_name`;
/// `None` when it does.
pub(super) fn layer_name_mismatch(
    text: &str,
    layer: &str,
    user_name: Option<&str>,
) -> Option<String> {
    let tree = match parse_sexp(text) {
        Ok(tree) => tree,
        Err(error) => return Some(format!("does not parse: {error}")),
    };
    let table = copperpour_sexp::layers::layers(&tree);
    match table.iter().find(|entry| entry.name == layer) {
        None => Some(format!("has no {layer} layer")),
        Some(entry) if entry.user_name.as_deref() == user_name => None,
        Some(entry) => Some(format!(
            "names {layer} '{}', not '{}'",
            entry.user_name.as_deref().unwrap_or(layer),
            user_name.unwrap_or(layer)
        )),
    }
}

pub(super) async fn handle_set_active_layer(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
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
pub(in crate::tools) fn board_layer_arg(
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
            format!(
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

/// The copper layer `name` spells exactly as KiCad writes it.
pub(in crate::tools) fn canonical_copper_layer(
    name: &str,
) -> Option<copperpour_ipc::proto::kiapi::board::types::BoardLayer> {
    if !copperpour_sexp::layers::is_copper_name(name) {
        return None;
    }
    let layer = builders::layer_from_name(name);
    (builders::layer_name(layer) == Some(name)).then_some(layer)
}

/// As [`board_layer_arg`], for a track: only copper, spelled as KiCad writes
/// it (#205). Copper has no display names, so `In01.Cu` is refused, and the
/// refusal names the layer the caller sent.
pub(in crate::tools) fn copper_layer_arg(
    args: &serde_json::Value,
    default: Option<&str>,
) -> Result<String, CallToolResult> {
    let layer = layer_arg(args, default)?;
    if canonical_copper_layer(layer).is_some() {
        Ok(layer.to_string())
    } else {
        Err(invalid_arg(
            "layer",
            format!("'{layer}' is not a KiCad copper layer; use F.Cu, B.Cu or In1.Cu..In30.Cu"),
        ))
    }
}
