//! Component, pad, and 2D board view query handlers.

use super::edit::{ambiguous_footprint_result, optional_kiid};
use crate::mcp::protocol::CallToolResult;
use crate::tools::sch_annotate::opt_string;
use crate::tools::{
    get_path, invalid_arg, opt_str_list, require_str, with_bound_board_ipc_classified,
    BoardBinding, ToolContext,
};
use anyhow::Context;
use serde_json::json;

pub(super) async fn handle_find_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let reference = match require_str(args, "reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let kiid = match optional_kiid(args) {
        Ok(kiid) => kiid,
        Err(e) => return Ok(e),
    };
    let lookup = ipc!(ctx, args, |c, document| c.find_footprint_in(
        document,
        &reference,
        kiid.as_deref()
    ));
    Ok(match lookup {
        copperpour_ipc::IpcFootprintLookupOutcome::Found(fp) => CallToolResult::json(&json!({
            "reference": fp.reference,
            "kiid": fp.kiid,
            "value": fp.value,
            "footprint": fp.footprint,
            "x": fp.position.x, "y": fp.position.y,
            "rotation": fp.rotation, "layer": fp.layer
        })),
        copperpour_ipc::IpcFootprintLookupOutcome::StaleTarget { target, reason } => {
            CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::StaleTarget {
                    target,
                    reason: reason.clone(),
                },
                format!("find_component refused: {reason}."),
            )
        }
        copperpour_ipc::IpcFootprintLookupOutcome::AmbiguousTarget {
            target,
            candidates,
            reason,
        } => ambiguous_footprint_result(
            target,
            candidates,
            format!("find_component refused: {reason}."),
        ),
    })
}

/// How many pads the saved file gives `reference`, or `None` when the file
/// has no footprint by that name.
pub(super) fn saved_pad_count(board_path: &std::path::Path, reference: &str) -> Option<usize> {
    let content = std::fs::read_to_string(board_path).ok()?;
    let tree = copperpour_sexp::parser::parse_sexp(&content).ok()?;
    tree.find_all("footprint")
        .into_iter()
        .find(|fp| {
            fp.find_all("property").iter().any(|p| {
                p.get(1).and_then(|n| n.as_str()) == Some("Reference")
                    && p.get(2).and_then(|n| n.as_str()) == Some(reference)
            })
        })
        .map(|fp| fp.find_all("pad").len())
}

pub(crate) fn file_pad_drill(
    pad: &copperpour_sexp::SexpNode,
) -> Option<copperpour_ipc::IpcPadDrill> {
    let drill = pad.find("drill")?;
    let oval = drill.get(1).and_then(copperpour_sexp::SexpNode::as_str) == Some("oval");
    let first = if oval { 2 } else { 1 };
    let x = drill.get_f64(first)?;
    let y = drill.get_f64(first + 1).unwrap_or(x);
    let offset = drill.find("offset").and_then(|offset| {
        Some(copperpour_ipc::IpcVector2 {
            x: offset.get_f64(1)?,
            y: offset.get_f64(2)?,
        })
    });
    Some(copperpour_ipc::IpcPadDrill {
        shape: Some(if oval { "oval" } else { "circle" }.to_string()),
        size: Some(copperpour_ipc::IpcVector2 { x, y }),
        offset,
        // The serialized pad drill does not independently name a layer span.
        // Do not turn the pad's wildcard/copper layer list into measured drill
        // endpoints; live IPC provides those when KiCad exposes them.
        start_layer: None,
        end_layer: None,
    })
}

/// Parse the geometry KiCad saved for one pad and express it in the same typed
/// shape returned by the live IPC path.
///
/// `x`, `y`, and `rotation_deg` are already in the caller's declared coordinate
/// space: board-space for `get_component_pads`, footprint-local for library
/// inspection.  Keeping this serializer shared prevents the two file readers
/// from drifting as new native pad fields are exposed.
pub(crate) fn pad_info_from_sexp(
    pad: &copperpour_sexp::SexpNode,
    x: f64,
    y: f64,
    rotation_deg: f64,
    net: String,
) -> anyhow::Result<copperpour_ipc::IpcPad> {
    let number = pad
        .get(1)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .context("pad has no readable number")?
        .to_string();
    let pad_type = pad
        .get(2)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .and_then(|kind| {
            match kind {
                "thru_hole" => Some("thru_hole"),
                "smd" => Some("smd"),
                "connect" => Some("edge_connector"),
                "np_thru_hole" => Some("np_thru_hole"),
                _ => None,
            }
            .map(str::to_string)
        });
    let shape = pad
        .get(3)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .and_then(|shape| {
            matches!(
                shape,
                "circle"
                    | "rect"
                    | "oval"
                    | "trapezoid"
                    | "roundrect"
                    | "chamfered_rect"
                    | "custom"
            )
            .then(|| shape.to_string())
        });
    let size = pad.find("size").and_then(|size| {
        Some(copperpour_ipc::IpcVector2 {
            x: size.get_f64(1)?,
            y: size.get_f64(2)?,
        })
    });
    let layers: Vec<String> = pad
        .find("layers")
        .and_then(copperpour_sexp::SexpNode::children)
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter_map(copperpour_sexp::SexpNode::as_str)
        .map(str::to_string)
        .collect();
    // The pad's shape offset, the same fact the live read reports on each
    // copper layer. KiCad nests it inside the `(drill …)` child, even on an
    // SMD pad whose drill names no size; a direct `(offset …)` child is not
    // a form KiCad writes, and is kept as a fallback.
    let offset = pad
        .find("drill")
        .and_then(|drill| drill.find("offset"))
        .or_else(|| pad.find("offset"))
        .and_then(|offset| {
            Some(copperpour_ipc::IpcVector2 {
                x: offset.get_f64(1)?,
                y: offset.get_f64(2)?,
            })
        });
    let corner_rounding_ratio = pad
        .find("roundrect_rratio")
        .and_then(|node| node.get_f64(1));
    let chamfer_ratio = pad.find("chamfer_ratio").and_then(|node| node.get_f64(1));
    let copper_layers = layers
        .iter()
        .filter(|layer| layer.as_str() == "*.Cu" || layer.ends_with(".Cu"))
        .map(|layer| copperpour_ipc::IpcPadLayerGeometry {
            layer: layer.clone(),
            shape: shape.clone(),
            size: size.clone(),
            offset: offset.clone(),
            corner_rounding_ratio,
            chamfer_ratio,
        })
        .collect();
    let uuid = pad
        .find_str("uuid")
        .filter(|uuid| !uuid.is_empty())
        .map(str::to_string);

    Ok(copperpour_ipc::IpcPad {
        uuid,
        number,
        x,
        y,
        net,
        layers,
        pad_type,
        rotation_deg: Some(rotation_deg),
        shape,
        size,
        drill: file_pad_drill(pad),
        copper_layers,
    })
}

pub(super) async fn handle_get_component_pads(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let source_selector = match crate::tools::board_source::BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let reference = match require_str(args, "reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    // The board open in KiCad first: a part placed but not yet saved has no
    // pads in the file at all, so reading the file would either error or
    // answer about a stale board while the writers in this toolset act on the
    // live one. The file stays the fallback for an offline session.
    let ipc_reference = reference.clone();
    let observation = crate::tools::board_source::read_board(
        ctx,
        &board_path,
        source_selector,
        "component pads",
        move |c, document| c.get_footprint_pads_in(document, &ipc_reference),
    )
    .await?;
    let saved_why = match observation {
        crate::tools::board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        // KiCad has the part and reports pads for it.
        crate::tools::board_source::BoardRead::Live(Some(pads)) if !pads.is_empty() => {
            let items: Vec<serde_json::Value> = pads
                .iter()
                .map(|pad| serde_json::to_value(pad).expect("IpcPad is serializable"))
                .collect();
            let mut body = json!({
                "reference": reference,
                "pad_count": items.len(),
                "pads": items,
                "source": "ipc"
            });
            crate::tools::board_source::provenance(
                &mut body,
                json!({ "pads": crate::tools::board_source::FROM_IPC }),
                crate::tools::board_source::live_evidence(),
            );
            return Ok(CallToolResult::json(&body));
        }
        // KiCad has the part and reports no pads. A pad-less footprint is
        // legal — a logo, a mounting graphic — so this is not wrong by
        // itself. But "no pads" is also what an unread response shape would
        // look like, and it reads as a plausible answer rather than a
        // failure, so it is refused whenever the saved file disagrees.
        //
        // That leaves one deliberate false positive: delete a footprint's pads
        // in KiCad without saving and the file still has them, so a correct
        // "no pads" is refused until the next save. Preferring that to
        // silently reporting an unread response as an empty pad list is the
        // whole point — and the message says which key to press.
        crate::tools::board_source::BoardRead::Live(Some(_)) => {
            if saved_pad_count(&board_path, &reference).is_some_and(|count| count > 0) {
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::Conflict {
                        paths: vec![board_path.display().to_string()],
                    },
                    format!(
                        "KiCad reports no pads for footprint '{reference}' while the saved file \
                         has some. Refusing to answer 'no pads' — save the board in KiCad and \
                         retry, and report this if it persists."
                    ),
                ));
            }
            let mut body = json!({
                "reference": reference,
                "pad_count": 0,
                "pads": [],
                "source": "ipc"
            });
            crate::tools::board_source::provenance(
                &mut body,
                json!({ "pads": crate::tools::board_source::FROM_IPC }),
                crate::tools::board_source::live_evidence(),
            );
            return Ok(CallToolResult::json(&body));
        }
        // KiCad holds this board and does not have the part: the file may
        // still carry a footprint the user has deleted, so answering from it
        // would be answering about a board that no longer exists.
        crate::tools::board_source::BoardRead::Live(None) => {
            let message = format!("Footprint '{reference}' not found on the board open in KiCad");
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "reference".to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        }
        crate::tools::board_source::BoardRead::Saved(why) => why,
    };

    let content = std::fs::read_to_string(&board_path)?;
    let tree = copperpour_sexp::parser::parse_sexp(&content)?;

    // Find the footprint with matching reference
    let fp_node = tree.find_all("footprint").into_iter().find(|fp| {
        fp.find_all("property").iter().any(|p| {
            p.get(1).and_then(|n| n.as_str()) == Some("Reference")
                && p.get(2).and_then(|n| n.as_str()) == Some(reference.as_str())
        })
    });

    let fp_node = match fp_node {
        Some(n) => n,
        None => {
            let message = format!("Footprint '{}' not found", reference);
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "reference".to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        }
    };

    // Either `(at ...)` or KiCad 10.99's `(transform ...)` (#74); never a guessed origin.
    let (fp_x, fp_y, fp_rot) = match copperpour_sexp::board::footprint_placement(fp_node) {
        Ok(placement) => placement,
        Err(error) => {
            let message = format!("Footprint '{reference}' placement cannot be read: {error}");
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        }
    };

    let mut pads = Vec::new();
    for pad in fp_node.find_all("pad") {
        let pad_number = pad
            .get(1)
            .and_then(copperpour_sexp::SexpNode::as_str)
            .unwrap_or("<unreadable>");
        let Some(pad_at) = pad.find("at") else {
            let message =
                format!("Pad '{pad_number}' on footprint '{reference}' has no readable position");
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        };
        let (Some(local_x), Some(local_y)) = (pad_at.get_f64(1), pad_at.get_f64(2)) else {
            let message =
                format!("Pad '{pad_number}' on footprint '{reference}' has an invalid position");
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        };
        // Transform local pad coords to board space (rotation only).
        // Uses the canonical KiCAD transform — see copperpour_sexp::geometry.
        let (board_x, board_y) =
            copperpour_sexp::geometry::transform_pad(local_x, local_y, fp_x, fp_y, fp_rot);
        // Three outcomes, deliberately distinguishable. No (net …) node at
        // all is an unconnected pad, and "" says so. A node we can read
        // gives its name. A node that is present but unreadable gives
        // null — previously it gave "" too, so a fully connected KiCad 10
        // pad was indistinguishable from an unconnected one. See
        // copperpour_sexp::net for the two shapes.
        let net = match pad.find("net") {
            None => json!(""),
            Some(node) => match copperpour_sexp::net::net_name(node) {
                Some(name) => json!(name),
                None => serde_json::Value::Null,
            },
        };
        // In a saved board KiCad writes the pad's effective board-space
        // angle here. Unlike a library footprint, adding the footprint
        // angle again would double-rotate the reported geometry.
        let rotation_deg = pad_at.get_f64(3).unwrap_or(0.0);
        let pad_info = match pad_info_from_sexp(
            pad,
            board_x,
            board_y,
            rotation_deg,
            net.as_str().unwrap_or_default().to_string(),
        ) {
            Ok(info) => info,
            Err(error) => {
                let message = format!(
                    "Could not read pad '{pad_number}' on footprint '{reference}': {error}"
                );
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::MalformedFile {
                        path: board_path.display().to_string(),
                        reason: message.clone(),
                    },
                    message,
                ));
            }
        };
        let mut value = serde_json::to_value(pad_info)?;
        // Preserve the established three-state net contract.  The shared
        // typed pad uses a string for known/unconnected values; malformed
        // saved net nodes remain an explicit JSON null here.
        value["net"] = net;
        pads.push(value);
    }

    let mut body = json!({
        "reference": reference,
        "pad_count": pads.len(),
        "pads": pads,
        "source": "file"
    });
    crate::tools::board_source::provenance(
        &mut body,
        json!({ "pads": crate::tools::board_source::FROM_SAVED_BOARD }),
        saved_why.evidence(),
    );
    Ok(CallToolResult::json(&body))
}

pub(super) async fn handle_get_pad_position(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let pad_number = match require_str(args, "pad_number") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pads_result = handle_get_component_pads(args, ctx).await?;
    if pads_result.is_error {
        return Ok(pads_result);
    }
    // Parse the result and filter for the specific pad number
    if let Some(crate::mcp::protocol::ToolContent::Text { text }) = pads_result.content.first() {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) {
            if let Some(pads) = parsed["pads"].as_array() {
                if let Some(pad) = pads
                    .iter()
                    .find(|p| p["number"].as_str() == Some(&pad_number))
                {
                    // Carry the pad list's source and provenance, so a caller
                    // measuring one pad can still tell whether it measured the
                    // live board and why any saved fallback occurred.
                    let mut pad = pad.clone();
                    if let Some(object) = pad.as_object_mut() {
                        if let Some(source) = parsed.get("source") {
                            object.insert("source".to_string(), source.clone());
                        }
                        if let Some(pad_source) = parsed.pointer("/sources/pads") {
                            object.insert("sources".to_string(), json!({ "pad": pad_source }));
                        }
                        if let Some(evidence) = parsed.get("source_evidence") {
                            object.insert("source_evidence".to_string(), evidence.clone());
                        }
                    }
                    return Ok(CallToolResult::json(&pad));
                }
            }
        }
    }
    let message = format!("Pad '{}' not found", pad_number);
    Ok(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::InvalidArgument {
            field: "pad_number".to_string(),
            reason: message.clone(),
        },
        message,
    ))
}

pub(super) async fn handle_get_component_list(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let references = match opt_str_list(args, "references") {
        Ok(Some(references)) if references.iter().any(String::is_empty) => {
            return Ok(invalid_arg(
                "references",
                "every entry must be a non-empty string",
            ))
        }
        Ok(references) => references,
        Err(refusal) => return Ok(refusal),
    };
    // KiCad ends every sheet path with `/`, so `/CH1` also finds `/CH1/`
    // and below, but not `/CH10/`.
    let sheet_name = match opt_string(args, "sheet_name") {
        Ok(Some(sheet_name)) if sheet_name.is_empty() => {
            return Ok(invalid_arg("sheet_name", "must not be empty"))
        }
        Ok(Some(sheet_name)) if !sheet_name.ends_with('/') => Some(format!("{sheet_name}/")),
        Ok(sheet_name) => sheet_name,
        Err(refusal) => return Ok(refusal),
    };
    let output = match opt_string(args, "output") {
        Ok(output) => output,
        Err(refusal) => return Ok(refusal),
    };
    // Refused before the board is read, as `run_drc` refuses its report path,
    // and checked again as the response is published.
    let destination = match output {
        Some(output) => {
            let checked =
                crate::tools::drc::ReportDestination::new(std::path::Path::new(&output), &board)
                    .map_err(|error| {
                        anyhow::anyhow!("could not resolve report destination {output}: {error}")
                    })?;
            let Some(destination) = checked else {
                return Ok(invalid_arg(
                    "output",
                    "destination overlaps the board or its project or custom-rules file, is a \
                     schematic file or a directory, has a non-directory ancestor, or cannot be \
                     resolved safely",
                ));
            };
            Some((output, destination))
        }
        None => None,
    };

    let fps = ipc!(ctx, args, |c| c.list_footprints());
    if let Some(references) = &references {
        let missing: Vec<&str> = references
            .iter()
            .filter(|reference| !fps.iter().any(|fp| &fp.reference == *reference))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Ok(invalid_arg(
                "references",
                &format!("not on this board: {}", missing.join(", ")),
            ));
        }
    }
    let on_sheet = |fp: &copperpour_ipc::IpcFootprint| match &sheet_name {
        Some(sheet_name) => fp
            .sheet_name
            .as_deref()
            .is_some_and(|held| held.starts_with(sheet_name)),
        None => true,
    };
    if let Some(sheet_name) = &sheet_name {
        if !fps.iter().any(on_sheet) {
            return Ok(invalid_arg(
                "sheet_name",
                &format!("no footprint on this board is on {sheet_name} or a sheet below it"),
            ));
        }
    }
    let items: Vec<serde_json::Value> = fps
        .iter()
        .filter(|fp| {
            references
                .as_ref()
                .is_none_or(|references| references.contains(&fp.reference))
        })
        .filter(|fp| on_sheet(fp))
        .map(|fp| {
            json!({
                "reference": fp.reference,
                "value": fp.value,
                "footprint": fp.footprint,
                "x": fp.position.x, "y": fp.position.y,
                "rotation": fp.rotation, "layer": fp.layer,
                "sheet_name": fp.sheet_name
            })
        })
        .collect();
    let count = items.len();
    let response = json!({ "count": count, "components": items });
    let Some((output, destination)) = destination else {
        return Ok(CallToolResult::json(&response));
    };
    let text = serde_json::to_string_pretty(&response)?;
    let failure = match tokio::task::spawn_blocking(move || destination.publish(&text)).await {
        Ok(Ok(())) => return Ok(CallToolResult::json(&json!({ "count": count }))),
        Ok(Err(failure)) => failure,
        // A write that did not return may have replaced the output.
        Err(error) => crate::tools::drc::ReportWriteFailure {
            error: error.into(),
            replacement_possible: true,
        },
    };
    Ok(publication_failure(output, &failure))
}

/// A failed `output` write, with what it may have left on disk.
fn publication_failure(
    output: String,
    failure: &crate::tools::drc::ReportWriteFailure,
) -> CallToolResult {
    use crate::mcp::error::ToolErrorKind;
    let error = &failure.error;
    if failure.replacement_possible {
        CallToolResult::error_kind(
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "publish_component_list".into(),
                path: output,
                reason: format!("{error:#}"),
            },
            "The full response may have replaced the output, but its publication could not be \
             verified. Inspect the output before running the call again.",
        )
    } else if error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<copperpour_sexp::SexpError>(),
            Some(copperpour_sexp::SexpError::Conflict { .. })
        )
    }) {
        CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![output],
            },
            "The output destination changed after it was checked. The response was not \
             published. Choose a safe output path.",
        )
    } else {
        CallToolResult::error_kind(
            ToolErrorKind::HandlerError {
                reason: format!("the full response was not written to {output}: {error:#}"),
            },
            "The output was not replaced, though directories made for it may remain. Choose a \
             writable output path and run the call again.",
        )
    }
}

pub(super) async fn handle_get_board_2d_view(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    use base64::Engine;
    let board_path = get_path(args, "board")?;
    let width = args["width"].as_u64().unwrap_or(800).clamp(100, 4000) as u32;
    let height = args["height"].as_u64().unwrap_or(600).clamp(100, 4000) as u32;

    let tmp = board_path.with_extension("render.png");
    crate::tools::cli::render_pcb_png(&ctx.config.kicad_cli, &board_path, &tmp, width, height)
        .await?;
    let bytes = tokio::fs::read(&tmp).await?;
    let _ = tokio::fs::remove_file(&tmp).await;

    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mut metadata = json!({
        "board": board_path.to_string_lossy(),
        "width": width,
        "height": height,
    });
    crate::tools::board_source::provenance(
        &mut metadata,
        json!({
            "board": crate::tools::board_source::FROM_SAVED_BOARD,
            "render": crate::tools::board_source::FROM_KICAD_CLI,
        }),
        crate::tools::board_source::saved_snapshot_evidence(ctx, &board_path),
    );
    let mut result = CallToolResult::json(&metadata);
    result
        .content
        .extend(CallToolResult::image(b64, "image/png").content);
    Ok(result)
}
