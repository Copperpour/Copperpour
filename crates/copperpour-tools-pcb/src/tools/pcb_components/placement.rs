//! Live IPC and closed-board fallback handlers for placing, moving, rotating,
//! flipping, deleting, arraying, aligning, and duplicating PCB footprints.

use super::FootprintLocks;
use super::closed_board::{
    ClosedBoardError, FootprintPlacementUpdate, board_contains_reference, closed_board_dry_run,
    closed_board_flip_dry_run, read_closed_board, set_closed_board_footprint_side,
    update_closed_board_footprint, update_closed_board_footprints_with_options,
};
use super::edit::{ambiguous_footprint_result, optional_kiid};
use super::footprint_data::{
    PreparedFootprintPlacement, is_legacy_module_footprint, read_footprint_source_or_error,
};
use crate::mcp::protocol::CallToolResult;
use crate::tools::pcb_board::{
    BoardWrite, NoLiveBoard, attempt_ipc_write, attempt_ipc_write_naming, refused_commit_result,
    refused_update_result,
};
use crate::tools::pcb_copper_check::{self, CheckOptions, Checked, PoseRequest};
use crate::tools::{
    BoardBinding, ToolContext, get_path, invalid_arg, require_array, require_f64, require_str,
    require_u64, with_bound_board_ipc_classified,
};
use anyhow::Context;
use copperpour_ipc::client::{IpcOutcomeUnknown, KiCadIpcClient};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Read a `[{x, y}, …]` argument into footprint-local millimetre pairs.
///
/// Each rejection names the offending index, because "each point needs a
/// numeric 'x'" on a twelve-vertex courtyard tells the caller nothing about
/// which vertex to fix.
pub(super) fn parse_points(value: &serde_json::Value) -> Result<Vec<(f64, f64)>, CallToolResult> {
    let array = value
        .as_array()
        .ok_or_else(|| invalid_arg("points", "missing or not an array of {x, y}"))?;

    let mut points = Vec::with_capacity(array.len());
    for (i, p) in array.iter().enumerate() {
        let x = p["x"]
            .as_f64()
            .ok_or_else(|| invalid_arg("points", format!("point {i} has no numeric 'x'")))?;
        let y = p["y"]
            .as_f64()
            .ok_or_else(|| invalid_arg("points", format!("point {i} has no numeric 'y'")))?;
        points.push((x, y));
    }
    Ok(points)
}

/// Structured rejection for any back-side (`B.*`) placement layer.
///
/// Placing on the back is not a layer rename: KiCAD's flip mirrors the
/// footprint's geometry (pad X positions negate, every front layer swaps with
/// its back counterpart per item). Until Copperpour implements that mirror,
/// pretending to support `B.Cu` silently produces wrong copper, so the layer
/// is refused up front — before anything is resolved, sent, or written.
pub(super) fn back_side_layer_error(layer: &str) -> Option<CallToolResult> {
    if !layer.starts_with("B.") {
        return None;
    }
    Some(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::InvalidArgument {
            field: "layer".to_string(),
            reason: format!("back-side placement on '{layer}' is not yet supported"),
        },
        format!(
            "Cannot place on '{layer}': back-side placement is not yet supported, \
             because a correct flip must mirror the footprint geometry rather than \
             just rename its layers. Place the footprint on F.Cu and flip it to the \
             back in KiCAD (select it and press F)."
        ),
    ))
}

/// Flip a footprint `place_component` has just created on F.Cu over to B.Cu
/// with KiCad's native `FlipItems` — the transform the GUI's F key performs,
/// 3D models included.
///
/// The flip keeps the anchor and negates the orientation, which is why the
/// footprint was built at the negated rotation. When the flip cannot be made
/// the new footprint is deleted again, so a refusal does not leave a part on
/// the wrong side of the board. `Ok(Err(…))` carries that refusal, or an
/// uncertain outcome when it is not confirmed what the board holds of
/// `placed` (#1925).
fn flip_new_footprint_to_back(
    client: &KiCadIpcClient,
    placed: &copperpour_ipc::IpcFootprint,
) -> anyhow::Result<Result<copperpour_ipc::IpcFootprint, CallToolResult>> {
    use copperpour_ipc::IpcFlipOutcome;
    // The flip and the removal go by KIID: another footprint may carry the
    // reference by now, and must not be flipped or deleted in its place.
    let reference = placed.reference.as_str();
    // Deletes the footprint again. `Ok` says how KiCad confirms that it is
    // off the board; `Err` is the result to return when that is not
    // confirmed, with `failure` and why.
    let remove_or_uncertain =
        |failure: &str| match client.delete_footprint_by_kiid(reference, &placed.kiid) {
            Ok(true) => Ok("The footprint created on F.Cu was removed again."),
            Ok(false) => Ok("The footprint created on F.Cu is no longer on the board."),
            Err(error) => Err(uncertain_placement(
                placed,
                &format!(
                    "{failure}. Removing the footprint created on F.Cu could not be confirmed: \
                 {error:#}"
                ),
            )),
        };
    let outcome = match client.flip_footprint(reference, Some(&placed.kiid), "B.Cu") {
        Ok(outcome) => outcome,
        Err(error) => {
            let failure = format!("flipping new footprint '{reference}' to B.Cu failed");
            return match remove_or_uncertain(&format!("{failure}: {error:#}")) {
                Ok(removed) => Err(error.context(format!("{failure}. {removed}"))),
                Err(uncertain) => Ok(Err(uncertain)),
            };
        }
    };
    match outcome {
        IpcFlipOutcome::Flipped { .. } => {
            // By KIID: another footprint may carry the reference by now.
            let flipped = client.list_footprints().map(|footprints| {
                footprints
                    .into_iter()
                    .find(|footprint| footprint.kiid == placed.kiid)
            });
            let unproven = match flipped {
                Ok(Some(flipped)) if flipped.layer == "B.Cu" => return Ok(Ok(flipped)),
                Ok(Some(flipped)) => format!("it reads back on {}", flipped.layer),
                Ok(None) => "it is missing from the read-back".to_string(),
                Err(error) => format!(
                    "it could not be read back: {}",
                    IpcOutcomeUnknown::format_read_error(&error)
                ),
            };
            Ok(Err(uncertain_placement(
                placed,
                &format!("KiCad reported flipping footprint '{reference}' to B.Cu, but {unproven}"),
            )))
        }
        IpcFlipOutcome::Unsupported { kicad_version } => {
            let needs = format!(
                "Placing on B.Cu over IPC uses KiCad's native footprint flip, which needs \
                 KiCad {FLIP_ITEMS_MIN_KICAD_VERSION} or newer"
            );
            let removed = match remove_or_uncertain(&needs) {
                Ok(removed) => removed,
                Err(uncertain) => return Ok(Err(uncertain)),
            };
            Ok(Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::UnsupportedCapability {
                    capability: "place_component on B.Cu".to_string(),
                    kicad_version: kicad_version.map(|version| version.full_version),
                },
                format!("{needs}. {removed}"),
            )))
        }
        // Never ambiguous here, since the flip goes by KIID.
        IpcFlipOutcome::StaleTarget { target, reason }
        | IpcFlipOutcome::AmbiguousTarget { target, reason, .. } => {
            let failure =
                format!("flipping new footprint '{reference}' to B.Cu was refused: {reason}");
            let removed = match remove_or_uncertain(&failure) {
                Ok(removed) => removed,
                Err(uncertain) => return Ok(Err(uncertain)),
            };
            Ok(Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::StaleTarget { target, reason },
                format!("{failure}. {removed}"),
            )))
        }
        IpcFlipOutcome::Uncertain { reason, .. } => Ok(Err(uncertain_placement(
            placed,
            &format!("KiCad accepted flipping footprint '{reference}' to B.Cu, but {reason}"),
        ))),
    }
}

/// `place_component`'s answer when KiCad created `placed`, but what the board
/// now holds of it is not confirmed.
fn uncertain_placement(placed: &copperpour_ipc::IpcFootprint, reason: &str) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
            operation: "place_component".to_string(),
            path: format!("{} ({})", placed.reference, placed.kiid),
            reason: reason.to_string(),
        },
        format!(
            "KiCad created footprint '{}', but its final state is not confirmed: {reason}. \
             Inspect the board in KiCad before placing it again.",
            placed.reference
        ),
        crate::tools::ipc_recovery::for_ipc_outcome_unknown(reason),
    )
}

pub(super) async fn handle_place_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let footprint = match require_str(args, "footprint") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let reference = match require_str(args, "reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let rotation = args["rotation"].as_f64().unwrap_or(0.0);
    let layer = args["layer"].as_str().unwrap_or("F.Cu").to_string();
    let on_back = match layer.as_str() {
        "F.Cu" => false,
        "B.Cu" => true,
        other => {
            return Ok(crate::tools::invalid_arg(
                "layer",
                format!("footprints are placed on F.Cu or B.Cu, got '{other}'"),
            ));
        }
    };
    let (library_path, source) =
        match read_footprint_source_or_error(&footprint, &board, Some("footprint")) {
            Ok(loaded) => loaded,
            Err(refusal) => return Ok(refusal),
        };
    // A pre-6.0 `(module …)` file — what easyeda2kicad and many vendor
    // downloads still write — is modernised by KiCad's own converter in a
    // private copy, so the library on disk is left exactly as it was.
    let source = if is_legacy_module_footprint(&source) {
        let entry = footprint
            .split_once(':')
            .map_or(footprint.as_str(), |(_, entry)| entry);
        match crate::tools::cli::upgrade_legacy_footprint(&ctx.config.kicad_cli, &source, entry)
            .await
        {
            Ok(upgraded) => upgraded,
            Err(error) => {
                let message = format!(
                    "{} is a pre-6.0 (module …) footprint and kicad-cli could not upgrade a \
                     copy of it: {error:#}. Convert the library with `kicad-cli fp upgrade \
                     <dir-or-file>`, then retry.",
                    library_path.display()
                );
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::MalformedFile {
                        path: library_path.display().to_string(),
                        reason: format!("pre-6.0 (module …) footprint upgrade failed: {error:#}"),
                    },
                    message,
                ));
            }
        }
    } else {
        source
    };
    let prepared = match PreparedFootprintPlacement::from_library(
        &source,
        &footprint,
        &reference,
        None,
        x,
        y,
        rotation,
        &layer,
        board.parent(),
    ) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(malformed_library(&library_path, &error)),
    };

    // Try IPC first. The fallback gate is the typed transport classification:
    // only when the transport is unreachable and this server has never
    // observed the requested board live is the guarded file path available.
    // A KiCad that answered — even with an error — fails closed.
    let footprint_ipc = footprint.clone();
    let reference_ipc = reference.clone();
    let requested_board = board.clone();
    let prepared_ipc = prepared.clone();
    let attempt = attempt_ipc_write(ctx, &board, "placement", move |c| {
        let mut prepared_ipc = prepared_ipc;
        // KiCad's flip folds the layers the board lacks onto In1.Cu.
        if on_back && prepared_ipc.has_custom_padstack() {
            let document = c.find_open_board(&requested_board)?;
            let copper = c.get_enabled_layers_in(document)?.copper_layer_count;
            prepared_ipc.keep_board_copper(copperpour_sexp::layers::CopperStack::new(copper)?);
        }
        let (carried, older_kicad) = prepared_ipc.resolve_kicad_carried(c)?;
        let item = prepared_ipc.ipc_item(&footprint_ipc, &reference_ipc, x, y, carried)?;
        let open_polygon = crate::tools::pcb_footprint_update::sends_open_polygon(&item);
        let placed = c.place_footprint_item(&requested_board, &reference_ipc, item)?;
        let placed = if on_back {
            match flip_new_footprint_to_back(c, &placed)? {
                Ok(placed) => placed,
                Err(refusal) => return Ok(Err(refusal)),
            }
        } else {
            placed
        };
        // The placement is confirmed by now, so a failed read of its models
        // must not report it as not written (#1925). A read that succeeds and
        // no longer lists the footprint does contradict the placement. By
        // KIID: the reference may be changed, or another footprint's, by now.
        let models = match c
            .find_open_board(&requested_board)
            .and_then(|document| c.footprint_3d_models_by_kiid_in(&document, &placed.kiid))
        {
            Ok(Some(models)) => Ok(models),
            Ok(None) => {
                let reason = "KiCad no longer lists it after confirming the placement";
                return Ok(Err(uncertain_placement(&placed, reason)));
            }
            Err(error) => Err(IpcOutcomeUnknown::format_read_error(&error)),
        };
        Ok(Ok((placed, models, older_kicad, open_polygon)))
    })
    .await?;

    match attempt {
        BoardWrite::Ipc(Ok((fp, models, older_kicad, open_polygon))) => {
            let mut response = json!({
                "placed": fp.reference,
                "kiid": fp.kiid,
                "footprint": fp.footprint,
                "x": fp.position.x, "y": fp.position.y,
                "rotation": fp.rotation, "layer": fp.layer,
                "models": models.as_ref().ok(),
                "source": "ipc",
                "undo": if on_back {
                    "Two KiCad undo steps: the placement on F.Cu, then KiCad's native flip to B.Cu."
                } else {
                    "One KiCad undo step reverses the placement."
                }
            });
            let models_unread = models.err().map(|reason| {
                format!(
                    "{reference} was placed, but its 3D models could not be read back, so \
                     models is null: {reason}"
                )
            });
            let warnings: Vec<_> = prepared
                .library_fields_not_carried(&footprint, &reference)
                .into_iter()
                .chain(models_unread)
                .collect();
            if !warnings.is_empty() {
                response["warning"] = json!(warnings.join(". "));
            }
            let not_carried = prepared.not_carried(older_kicad.as_ref());
            if !not_carried.is_empty() {
                response["not_carried"] = json!(not_carried);
            }
            if open_polygon {
                response["diagnostics"] =
                    json!([crate::tools::pcb_footprint_update::reopen_for_drc_note(
                        &fp.reference
                    )]);
            }
            Ok(CallToolResult::json(&response))
        }
        BoardWrite::Ipc(Err(refusal)) => Ok(refusal),
        BoardWrite::Refused(result) => Ok(result),
        BoardWrite::File(reason) => {
            // No live KiCad on the other end of this transport: fall back to
            // editing the board file directly.
            match board_contains_reference(&board, &reference) {
                Ok(true) => {
                    return Ok(CallToolResult::error_kind(
                        crate::mcp::error::ToolErrorKind::InvalidArgument {
                            field: "reference".to_string(),
                            reason: format!(
                                "footprint reference '{reference}' already exists on the board"
                            ),
                        },
                        format!("Footprint reference '{reference}' already exists on the board"),
                    ));
                }
                Ok(false) => {}
                Err(error) => return error.into_result(&board),
            }
            let content = match read_closed_board(&board) {
                Ok(content) => content,
                Err(error) => return error.into_result(&board),
            };
            if let Err(error) = prepared.file_block(&content) {
                let reason = format!("{error:#}");
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::PlanBlocked {
                        operation: "place_component".to_string(),
                        reasons: vec![reason.clone()],
                    },
                    format!("{reason}. The board file was not modified."),
                ));
            }
            if let Err(error) = prepared.insert_into_board(&board) {
                return ClosedBoardError::Io(error).into_result(&board);
            }
            Ok(closed_board_result(
                json!({
                    "placed": reference,
                    "footprint": footprint,
                    "x": x, "y": y, "rotation": rotation, "layer": layer,
                }),
                &reason,
            ))
        }
    }
}

fn placement_options(
    args: &serde_json::Value,
    tool: &'static str,
) -> Result<CheckOptions, CallToolResult> {
    Ok(CheckOptions {
        locks: FootprintLocks::from_args(args, tool)?,
        ..CheckOptions::from_args(args)?
    })
}

/// The `reference` of the footprint a write names. An empty one names none,
/// though a board can hold footprints without a reference (#1926).
fn require_reference(args: &serde_json::Value) -> Result<String, CallToolResult> {
    match require_str(args, "reference")? {
        "" => Err(invalid_arg("reference", "must not be empty")),
        reference => Ok(reference.to_string()),
    }
}

pub(super) async fn handle_move_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match require_reference(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let options = match placement_options(args, "move_component") {
        Ok(options) => options,
        Err(e) => return Ok(e),
    };

    let ref_ipc = reference.clone();
    let requests = vec![PoseRequest::Move {
        reference: reference.clone(),
        x_mm: x,
        y_mm: y,
    }];
    let named = requests.clone();
    match attempt_ipc_write_naming(
        ctx,
        &board,
        "move",
        move |refusal| pcb_copper_check::refusal_kind("move_component", &named, refusal),
        move |c, document| {
            pcb_copper_check::check_then_apply(
                c,
                document.clone(),
                "move_component",
                &requests,
                options,
                |c| c.move_footprint_verified_in(document, &ref_ipc, x, y),
            )
            .or_else(|error| {
                refused_update_result("move_component", "move", error).map(Checked::Refused)
            })
        },
    )
    .await?
    {
        BoardWrite::Ipc(Checked::Applied { check, applied }) => Ok(check.applied_result(
            json!({ "moved": reference, "x": applied.x, "y": applied.y, "source": "ipc" }),
        )),
        BoardWrite::Ipc(Checked::Blocked(check)) => Ok(check.blocked_result("move_component")),
        BoardWrite::Ipc(Checked::DryRun(check)) => Ok(check.dry_run_result()),
        BoardWrite::Ipc(Checked::Refused(refused)) => Ok(refused),
        BoardWrite::Refused(result) => Ok(result),
        BoardWrite::File(reason) if options.dry_run => closed_board_dry_run(
            &board,
            &[(reference, FootprintPlacementUpdate::Move { x, y })],
            options.locks,
            &reason,
        ),
        BoardWrite::File(reason) => {
            match update_closed_board_footprint(
                &board,
                &reference,
                FootprintPlacementUpdate::Move { x, y },
                options.locks,
            ) {
                Ok(()) => Ok(closed_board_result(
                    json!({
                        "moved": reference,
                        "x": x,
                        "y": y,
                        "copper_check": pcb_copper_check::not_run_on_closed_board()
                    }),
                    &reason,
                )),
                Err(error) => error.into_result(&board),
            }
        }
    }
}

pub(super) async fn handle_list_board_footprint_graphics(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let reference = match require_str(args, "reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer_filter = args["layer"].as_str().map(|s| s.to_string());
    let board_coordinates = match &args["coordinates"] {
        serde_json::Value::Null => false,
        serde_json::Value::String(frame) if frame == "footprint" => false,
        serde_json::Value::String(frame) if frame == "board" => true,
        other => {
            return Ok(crate::tools::invalid_arg(
                "coordinates",
                format!("must be footprint or board, got {other}"),
            ));
        }
    };

    let ref_ipc = reference.clone();
    let failed =
        |failure| typed_failure_result("list_board_footprint_graphics", "reference", failure);
    let graphics: Vec<copperpour_ipc::types::IpcFootprintGraphic> =
        ipc!(ctx, args, failed, |c, _| c
            .list_footprint_graphics(&ref_ipc, board_coordinates));

    let graphics: Vec<_> = graphics
        .into_iter()
        .filter(|g| layer_filter.as_deref().is_none_or(|l| g.layer == l))
        .collect();

    let mut body = json!({
        "count": graphics.len(),
        "reference": reference,
        "coordinates": if board_coordinates { "board" } else { "footprint" },
        "graphics": graphics,
    });
    crate::tools::board_source::provenance(
        &mut body,
        json!({ "graphics": crate::tools::board_source::FROM_IPC }),
        crate::tools::board_source::live_evidence(),
    );
    Ok(CallToolResult::json(&body))
}

pub(super) async fn handle_edit_board_footprint_graphic(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let reference = match require_str(args, "reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    // A malformed `points` is the caller's mistake, so it gets the structured
    // `invalid_argument` the rest of this file returns — bubbling `anyhow`
    // here would surface it as a handler error with the offending field
    // flattened into prose, which is the class #194 is open against.
    let points = match parse_points(&args["points"]) {
        Ok(p) => p,
        Err(e) => return Ok(e),
    };

    let (ref_ipc, uuid_ipc, pts) = (reference.clone(), uuid.clone(), points.clone());
    let failed =
        |failure| typed_failure_result("edit_board_footprint_graphic", "reference", failure);
    let edited = ipc!(ctx, args, failed, |c, document| {
        if let Some(refused) = crate::tools::pcb_footprint_update::refuse_owned_groups(
            c,
            &document,
            "edit_board_footprint_graphic",
            "edit the graphic of",
            Some(&[ref_ipc.as_str()]),
        )? {
            return Ok(Err(refused));
        }
        let kind = c.set_footprint_graphic_points(&ref_ipc, &uuid_ipc, &pts)?;
        // KiCad accepted the edit, so a failed readback must not read as
        // "nothing written": keep it apart from the errors above.
        let stored = c
            .list_footprint_graphics(&ref_ipc, false)
            .and_then(|graphics| {
                graphics
                    .into_iter()
                    .find(|graphic| graphic.uuid == uuid_ipc)
                    .ok_or_else(|| anyhow::anyhow!("KiCad no longer lists the graphic"))
            });
        Ok(Ok((kind, stored)))
    });
    let (kind, stored) = match edited {
        Ok(edited) => edited,
        Err(refused) => return Ok(refused),
    };
    let stored = match stored {
        Ok(stored) => stored,
        Err(error) => {
            let reason =
                format!("reading graphic '{uuid}' of '{reference}' back failed: {error:#}");
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
                    operation: "edit_board_footprint_graphic".to_string(),
                    path: get_path(args, "board")?.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "KiCad accepted the new outline, but {reason}, so what it now holds is \
                     unproven. Call list_board_footprint_graphics before retrying."
                ),
            ));
        }
    };

    // The count KiCad stored, which can differ from the points sent.
    let mut response = json!({
        "edited": reference,
        "uuid": uuid,
        "kind": kind,
        "points": stored.points.len(),
    });
    // Right after this edit, only an outline sent open keeps a last point
    // equal to its first.
    if stored.points.first() == stored.points.last() {
        response["diagnostics"] = json!([crate::tools::pcb_footprint_update::reopen_for_drc_note(
            &reference
        )]);
    }
    Ok(CallToolResult::json(&response))
}

pub(super) async fn handle_rotate_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match require_reference(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let rotation = match require_f64(args, "rotation") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let options = match placement_options(args, "rotate_component") {
        Ok(options) => options,
        Err(e) => return Ok(e),
    };

    let ref_ipc = reference.clone();
    let requests = vec![PoseRequest::Rotate {
        reference: reference.clone(),
        rotation_deg: rotation,
    }];
    let named = requests.clone();
    match attempt_ipc_write_naming(
        ctx,
        &board,
        "rotation",
        move |refusal| pcb_copper_check::refusal_kind("rotate_component", &named, refusal),
        move |c, document| {
            pcb_copper_check::check_then_apply(
                c,
                document,
                "rotate_component",
                &requests,
                options,
                |c| c.rotate_footprint(&ref_ipc, rotation),
            )
            .or_else(|error| {
                refused_update_result("rotate_component", "rotation", error).map(Checked::Refused)
            })
        },
    )
    .await?
    {
        BoardWrite::Ipc(Checked::Applied { check, .. }) => Ok(check.applied_result(json!({
            "rotated": reference,
            "rotation": rotation,
            "source": "ipc"
        }))),
        BoardWrite::Ipc(Checked::Blocked(check)) => Ok(check.blocked_result("rotate_component")),
        BoardWrite::Ipc(Checked::DryRun(check)) => Ok(check.dry_run_result()),
        BoardWrite::Ipc(Checked::Refused(refused)) => Ok(refused),
        BoardWrite::Refused(result) => Ok(result),
        BoardWrite::File(reason) if options.dry_run => closed_board_dry_run(
            &board,
            &[(reference, FootprintPlacementUpdate::Rotate { rotation })],
            options.locks,
            &reason,
        ),
        BoardWrite::File(reason) => {
            match update_closed_board_footprint(
                &board,
                &reference,
                FootprintPlacementUpdate::Rotate { rotation },
                options.locks,
            ) {
                Ok(()) => Ok(closed_board_result(
                    json!({
                        "rotated": reference,
                        "rotation": rotation,
                        "copper_check": pcb_copper_check::not_run_on_closed_board()
                    }),
                    &reason,
                )),
                Err(error) => error.into_result(&board),
            }
        }
    }
}

/// The library footprint as written cannot be placed.
fn malformed_library(library_path: &Path, error: &anyhow::Error) -> CallToolResult {
    let message = error.to_string();
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::MalformedFile {
            path: library_path.display().to_string(),
            reason: message.clone(),
        },
        message,
    )
}

/// A closed-board edit's success: the tool's own `fields`, the file source,
/// and why no live board was used.
fn closed_board_result(mut fields: serde_json::Value, reason: &NoLiveBoard) -> CallToolResult {
    fields["source"] = json!("file");
    fields["fallback_reason"] = reason.evidence();
    fields["warning"] = json!(reason.warning());
    CallToolResult::json(&fields)
}

fn parse_component_placements(
    args: &serde_json::Value,
) -> Result<Vec<copperpour_ipc::types::IpcFootprintPlacement>, CallToolResult> {
    let values = require_array(args, "placements")?;
    if values.is_empty() {
        return Err(invalid_arg(
            "placements",
            "must contain at least one placement",
        ));
    }

    let mut references = HashSet::new();
    let mut placements = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        let field = |name: &str| format!("placements[{index}].{name}");
        let Some(object) = value.as_object() else {
            return Err(invalid_arg(
                &format!("placements[{index}]"),
                "must be an object",
            ));
        };
        let reference = object
            .get("reference")
            .and_then(serde_json::Value::as_str)
            .filter(|reference| !reference.is_empty())
            .ok_or_else(|| invalid_arg(&field("reference"), "missing or empty"))?
            .to_string();
        if !references.insert(reference.clone()) {
            return Err(invalid_arg(
                &field("reference"),
                format!("duplicate footprint reference '{reference}'"),
            ));
        }
        let number = |name: &str| {
            object
                .get(name)
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| invalid_arg(&field(name), "missing or not a number"))
        };
        placements.push(copperpour_ipc::types::IpcFootprintPlacement {
            reference,
            x: number("x")?,
            y: number("y")?,
            rotation: number("rotation")?,
        });
    }
    Ok(placements)
}

pub(super) async fn handle_set_component_placements(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let placements = match parse_component_placements(args) {
        Ok(placements) => placements,
        Err(error) => return Ok(error),
    };

    let options = match placement_options(args, "set_component_placements") {
        Ok(options) => options,
        Err(error) => return Ok(error),
    };

    const TOOL: &str = "set_component_placements";
    const WHAT: &str = "component placement batch";
    let placements_ipc = placements.clone();
    let requests: Vec<_> = placements.iter().cloned().map(PoseRequest::Set).collect();
    let named = requests.clone();
    match attempt_ipc_write_naming(
        ctx,
        &board,
        WHAT,
        move |refusal| pcb_copper_check::refusal_kind(TOOL, &named, refusal),
        move |client, document| {
            pcb_copper_check::check_then_apply(
                client,
                document,
                TOOL,
                &requests,
                options,
                |client| client.set_footprint_placements(&placements_ipc),
            )
            .or_else(|error| refused_commit_result(TOOL, WHAT, error).map(Checked::Refused))
        },
    )
    .await?
    {
        BoardWrite::Ipc(Checked::Applied { applied, check }) => Ok(check.applied_result(json!({
            "count": applied.len(),
            "placements": applied,
            "source": "ipc",
            "undo": "One KiCad undo step reverses the whole placement batch."
        }))),
        BoardWrite::Ipc(Checked::Blocked(check)) => Ok(check.blocked_result(TOOL)),
        BoardWrite::Ipc(Checked::DryRun(check)) => Ok(check.dry_run_result()),
        BoardWrite::Ipc(Checked::Refused(refused)) => Ok(refused),
        BoardWrite::Refused(result) => Ok(result),
        BoardWrite::File(reason) if options.dry_run => {
            let updates: Vec<_> = placements
                .iter()
                .map(|placement| {
                    (
                        placement.reference.clone(),
                        FootprintPlacementUpdate::Set {
                            x: placement.x,
                            y: placement.y,
                            rotation: placement.rotation,
                        },
                    )
                })
                .collect();
            closed_board_dry_run(&board, &updates, options.locks, &reason)
        }
        BoardWrite::File(reason) => {
            match update_closed_board_footprints_with_options(&board, &placements, options.locks) {
                Ok(applied) => Ok(closed_board_result(
                    json!({
                        "count": applied.len(),
                        "placements": applied,
                        "copper_check": pcb_copper_check::not_run_on_closed_board()
                    }),
                    &reason,
                )),
                Err(error) => error.into_result(&board),
            }
        }
    }
}

/// Minimum KiCad version whose native `FlipItems` command Copperpour drives over
/// IPC (issue #604). Older reachable KiCad answers `AS_UNHANDLED`, which this
/// handler treats as authoritative capability evidence, never inferred from a
/// version string on its own.
pub(super) const FLIP_ITEMS_MIN_KICAD_VERSION: &str = "10.0.6";

pub(super) async fn handle_flip_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match require_str(args, "reference") {
        Ok(value) => value.to_string(),
        Err(error) => return Ok(error),
    };
    let layer = match require_str(args, "layer") {
        Ok(value) if matches!(value, "F.Cu" | "B.Cu") => value.to_string(),
        Ok(value) => {
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "layer".to_string(),
                    reason: format!("must be F.Cu or B.Cu, got '{value}'"),
                },
                format!("Footprints can only be flipped between F.Cu and B.Cu, got '{value}'"),
            ));
        }
        Err(error) => return Ok(error),
    };
    let kiid = match optional_kiid(args) {
        Ok(kiid) => kiid,
        Err(error) => return Ok(error),
    };
    // With its KIID, a footprint that has no reference is named exactly.
    if kiid.is_none()
        && let Err(error) = require_reference(args)
    {
        return Ok(error);
    }
    let options = match placement_options(args, "flip_component") {
        Ok(options) => options,
        Err(error) => return Ok(error),
    };

    // KiCad 10.0.6 added a native FlipItems IPC command, so an open board now
    // flips through the same live-IPC-preferred-with-fallback shape as
    // set_component_placements, rather than refusing outright whenever KiCad
    // is reachable. The closed-board file fallback is unchanged (issue #604).
    //
    // KiCad gives a via or track the net of a flipped pad that lands on it
    // (#261), so the flip is checked first. The target is resolved as the
    // flip resolves it; a reference or KIID that names no single footprint
    // gets the flip's own refusal, unchecked.
    let reference_ipc = reference.clone();
    let kiid_ipc = kiid.clone();
    let layer_ipc = layer.clone();
    match attempt_ipc_write_naming(
        ctx,
        &board,
        "footprint flip",
        |refusal| {
            let operation = match refusal.cause {
                copperpour_ipc::PreflightCause::LockedFootprints { .. } => "flip_component",
                _ => "footprint flip",
            };
            crate::tools::pcb_board::preflight_refusal_kind(operation, refusal, |_, field| {
                field.to_string()
            })
        },
        move |c, document| {
            use copperpour_ipc::{IpcFlipOutcome, IpcFootprintLookupOutcome};
            let found =
                match c.find_footprint_in(document.clone(), &reference_ipc, kiid_ipc.as_deref())? {
                    IpcFootprintLookupOutcome::Found(found) => found,
                    IpcFootprintLookupOutcome::StaleTarget { target, reason } => {
                        return Ok(Err(IpcFlipOutcome::StaleTarget { target, reason }));
                    }
                    IpcFootprintLookupOutcome::AmbiguousTarget {
                        target,
                        candidates,
                        reason,
                    } => {
                        return Ok(Err(IpcFlipOutcome::AmbiguousTarget {
                            target,
                            candidates,
                            reason,
                        }));
                    }
                };
            let requests = [PoseRequest::Flip {
                reference: reference_ipc.clone(),
                kiid: found.kiid.clone(),
                layer: copperpour_ipc::builders::layer_from_name(&layer_ipc),
            }];
            let check = pcb_copper_check::check_live(
                c,
                document,
                &requests,
                &HashSet::new(),
                options.locks,
            )?;
            pcb_copper_check::apply_unless_blocked(c, check, options, |c| {
                c.flip_footprint(&reference_ipc, Some(&found.kiid), &layer_ipc)
            })
            .map(Ok)
        },
    )
    .await?
    {
        BoardWrite::Ipc(Ok(Checked::Applied {
            applied:
                copperpour_ipc::IpcFlipOutcome::Flipped {
                    reference,
                    kiid,
                    previous_layer,
                    layer,
                    already_on_layer,
                    models,
                },
            check,
        })) => Ok(check.applied_result(flipped_json(
            &reference,
            &kiid,
            &previous_layer,
            &layer,
            already_on_layer,
            &models,
        ))),
        BoardWrite::Ipc(Ok(Checked::Applied { applied, .. })) => Ok(flip_outcome_result(applied)),
        BoardWrite::Ipc(Ok(Checked::Blocked(check))) => Ok(check.blocked_result("flip_component")),
        BoardWrite::Ipc(Ok(Checked::DryRun(check))) => Ok(check.dry_run_result()),
        BoardWrite::Ipc(Ok(Checked::Refused(refused))) => Ok(refused),
        BoardWrite::Ipc(Err(outcome)) => Ok(flip_outcome_result(outcome)),
        BoardWrite::Refused(result) => Ok(result),
        BoardWrite::File(reason) if options.dry_run => closed_board_flip_dry_run(
            &board,
            &reference,
            kiid.as_deref(),
            &layer,
            options.locks,
            &reason,
        ),
        BoardWrite::File(reason) => {
            match set_closed_board_footprint_side(
                &board,
                &reference,
                kiid.as_deref(),
                &layer,
                options.locks,
            ) {
                Ok(changed) => Ok(closed_board_result(
                    json!({
                        "flipped": reference,
                        "layer": layer,
                        "changed": changed,
                        "copper_check": pcb_copper_check::not_run_on_closed_board()
                    }),
                    &reason,
                )),
                Err(error) => error.into_result(&board),
            }
        }
    }
}

/// The success body of a flip, from its `Flipped` outcome.
fn flipped_json(
    reference: &str,
    kiid: &str,
    previous_layer: &str,
    layer: &str,
    already_on_layer: bool,
    models: &[copperpour_ipc::types::IpcFootprint3DModel],
) -> serde_json::Value {
    json!({
        "flipped": reference,
        "kiid": kiid,
        "previous_layer": previous_layer,
        "layer": layer,
        "already_on_layer": already_on_layer,
        "models": models,
        "source": "ipc",
        "undo": "One KiCad undo step reverses the flip."
    })
}

/// Turn a [`copperpour_ipc::IpcFlipOutcome`] into the tool's `CallToolResult`.
///
/// `Flipped` is the only case reported as a plain success. `Unsupported` and
/// `Uncertain` are both IPC-observed states — the board is open and
/// reachable — so neither one may fall back to the file path; each gets its
/// own structured result naming what the caller should do next.
pub(super) fn flip_outcome_result(outcome: copperpour_ipc::IpcFlipOutcome) -> CallToolResult {
    use copperpour_ipc::IpcFlipOutcome;
    match outcome {
        IpcFlipOutcome::Flipped {
            reference,
            kiid,
            previous_layer,
            layer,
            already_on_layer,
            models,
        } => CallToolResult::json(&flipped_json(
            &reference,
            &kiid,
            &previous_layer,
            &layer,
            already_on_layer,
            &models,
        )),
        IpcFlipOutcome::Unsupported { kicad_version } => CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::UnsupportedCapability {
                capability: "flip_component".to_string(),
                kicad_version: kicad_version.map(|v| v.full_version),
            },
            format!(
                "The running KiCad endpoint answered AS_UNHANDLED for the native footprint-flip \
                 command. Copperpour requires KiCad {FLIP_ITEMS_MIN_KICAD_VERSION} or newer to flip \
                 a footprint on an open board over IPC. The board file was not modified."
            ),
        ),
        IpcFlipOutcome::StaleTarget { target, reason } => CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::StaleTarget {
                target,
                reason: reason.clone(),
            },
            format!("flip_component refused: {reason}. Nothing was written."),
        ),
        IpcFlipOutcome::AmbiguousTarget {
            target,
            candidates,
            reason,
        } => ambiguous_footprint_result(
            target,
            candidates,
            format!("flip_component refused: {reason}. Nothing was written."),
        ),
        IpcFlipOutcome::Uncertain {
            reference,
            kiid,
            requested_layer,
            reason,
        } => CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
                operation: "flip_component".to_string(),
                path: format!("{reference} ({kiid})"),
                reason: reason.clone(),
            },
            format!(
                "KiCad's footprint-flip mutation for '{reference}' toward {requested_layer} may \
                 or may not have taken effect: {reason}. Inspect the board in KiCad and reconcile \
                 before retrying — this may not be a no-op."
            ),
        ),
    }
}

pub(super) async fn handle_delete_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let reference = match require_reference(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let locks = match FootprintLocks::from_args(args, "delete_component") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let board = get_path(args, "board")?;
    let ref_ipc = reference.clone();
    Ok(
        match with_bound_board_ipc_classified(ctx, &board, move |c, document| {
            c.delete_footprint_in_checked(document, &ref_ipc, |footprint| {
                locks.check([(
                    ref_ipc.as_str(),
                    copperpour_ipc::builders::footprint_is_locked(footprint),
                )])?;
                Ok(())
            })
        })
        .await?
        {
            Ok(BoardBinding::Bound(())) => CallToolResult::json(&json!({ "deleted": reference })),
            Ok(BoardBinding::Unserved { absence, message }) => {
                crate::tools::ipc_unserved_result(absence, &message)
            }
            Err(failure) => delete_failure_result(&reference, failure),
        },
    )
}

/// The result for a failed live call of `tool`. A refusal Copperpour made is
/// typed, naming `argument` when it is about a footprint; every other failure
/// keeps the shared classification.
pub(in crate::tools) fn typed_failure_result(
    tool: &str,
    argument: &str,
    failure: copperpour_ipc::IpcFailure,
) -> CallToolResult {
    let refusal = match &failure {
        copperpour_ipc::IpcFailure::Preflight(refusal)
            if crate::tools::unready_status(&failure).is_none() =>
        {
            refusal
        }
        _ => return crate::tools::ipc_failure_result(failure),
    };
    CallToolResult::error_kind_with_recovery(
        crate::tools::pcb_board::preflight_refusal_kind(tool, refusal, |_, _| argument.to_string()),
        refusal.reason.clone(),
        crate::tools::ipc_recovery::for_preflight_refusal(refusal),
    )
}

/// The result for a failed `delete_component`. A refusal Copperpour made, or
/// one KiCad stated for this footprint, is typed as such, with nothing
/// applied: the call sends one delete of one item. Every other failure keeps
/// the shared classification.
fn delete_failure_result(reference: &str, failure: copperpour_ipc::IpcFailure) -> CallToolResult {
    use crate::mcp::error::ToolErrorKind;
    use copperpour_ipc::IpcFailure;
    use copperpour_ipc::client::{ItemRejection, ItemRejectionRollback};
    use copperpour_ipc::proto::kiapi::common::commands::ItemDeletionStatus;

    const TOOL: &str = "delete_component";
    let message = failure.message().to_string();
    let blocked = || ToolErrorKind::PlanBlocked {
        operation: TOOL.to_string(),
        reasons: vec![message.clone()],
    };
    let kind = match &failure {
        IpcFailure::Preflight(_) => return typed_failure_result(TOOL, "reference", failure),
        IpcFailure::ItemRejected {
            rejection,
            rollback: ItemRejectionRollback::NotEstablished,
            ..
        } => match rejection.as_ref() {
            ItemRejection::Delete { rejected_items, .. }
                if rejected_items
                    .iter()
                    .any(|item| item.status == ItemDeletionStatus::IdsNonexistent) =>
            {
                ToolErrorKind::StaleTarget {
                    target: reference.to_string(),
                    reason: message.clone(),
                }
            }
            _ => blocked(),
        },
        IpcFailure::Rejected {
            status: Some(status),
            ..
        } if copperpour_ipc::client::is_explicit_refusal(status)
            || status == "IRS_DOCUMENT_NOT_FOUND" =>
        {
            blocked()
        }
        _ => return crate::tools::ipc_failure_result(failure),
    };
    let recovery = crate::tools::ipc_recovery::for_refused_footprint_write(
        &failure,
        format!("KiCad refused to delete footprint '{reference}'."),
        "Address KiCad's reason, or list the board's footprints again.",
        "List the live board's footprints to see whether this one is still there.",
    );
    CallToolResult::error_kind_with_recovery(kind, message, recovery)
}

pub(super) async fn handle_place_array(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let footprint = match require_str(args, "footprint") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let start_x = match require_f64(args, "start_x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let start_y = match require_f64(args, "start_y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    // `count_x` is schema-required and defaulted to 1, so a caller who meant a
    // 10x10 grid and mistyped the key got a single column of real footprints
    // committed to the live board, and `{"placed_count": N}` back. The zero
    // guard below could never fire on that path either — 1 is not 0 — so it
    // only ever caught an explicit zero, which it still does (#218).
    let count_x = match require_u64(args, "count_x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let count_y = args["count_y"].as_u64().unwrap_or(1);
    let Some(total_count) = count_x.checked_mul(count_y) else {
        let message = "Array dimensions overflow.".to_string();
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "count_x".to_string(),
                reason: message.clone(),
            },
            message,
        ));
    };
    if count_x == 0 || count_y == 0 || total_count > 10_000 {
        let field = if count_x == 0 {
            "count_x"
        } else if count_y == 0 {
            "count_y"
        } else {
            "count_x"
        };
        let message =
            "Array dimensions must be non-zero and contain at most 10,000 components.".to_string();
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: field.to_string(),
                reason: message.clone(),
            },
            message,
        ));
    }
    let count_x = count_x as usize;
    let count_y = count_y as usize;
    let spacing_x = match require_f64(args, "spacing_x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let spacing_y = args["spacing_y"].as_f64().unwrap_or(spacing_x);
    let prefix = args["ref_prefix"].as_str().unwrap_or("U").to_string();
    let ref_start = args["ref_start"].as_u64().unwrap_or(1);
    if ref_start.checked_add(total_count - 1).is_none() {
        let message = "Reference number overflow.".to_string();
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "ref_start".to_string(),
                reason: message.clone(),
            },
            message,
        ));
    }
    let (library_path, source) =
        match read_footprint_source_or_error(&footprint, &board, Some("footprint")) {
            Ok(loaded) => loaded,
            Err(refusal) => return Ok(refusal),
        };
    let mut planned = Vec::with_capacity(total_count as usize);
    for row in 0..count_y {
        for col in 0..count_x {
            let x = start_x + col as f64 * spacing_x;
            let y = start_y + row as f64 * spacing_y;
            let reference = format!("{prefix}{}", ref_start + planned.len() as u64);
            let prepared = match PreparedFootprintPlacement::from_library_for_ipc(
                &source, &footprint, &reference, None, x, y, 0.0, "F.Cu",
            ) {
                Ok(prepared) => prepared,
                Err(error) => return Ok(malformed_library(&library_path, &error)),
            };
            planned.push((reference, prepared, x, y));
        }
    }

    let footprint_id = footprint.clone();
    let (placed, not_carried) = match with_bound_board_ipc_classified(ctx, &board, move |c, _| {
        let existing = c
            .list_footprints()?
            .into_iter()
            .map(|footprint| footprint.reference)
            .collect::<HashSet<_>>();
        let conflicts = planned
            .iter()
            .filter(|(reference, _, _, _)| existing.contains(reference))
            .map(|(reference, _, _, _)| reference.as_str())
            .collect::<Vec<_>>();
        if !conflicts.is_empty() {
            let message = format!(
                "footprint references already exist on the board: {}",
                conflicts.join(", ")
            );
            return Ok(Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "ref_start".to_string(),
                    reason: message.clone(),
                },
                message,
            )));
        }

        let (carried, older_kicad) = match planned.first() {
            Some((_, first, _, _)) => first.resolve_kicad_carried(c)?,
            None => (Default::default(), None),
        };
        let not_carried = planned
            .first()
            .map(|(_, first, _, _)| first.not_carried(older_kicad.as_ref()))
            .unwrap_or_default();

        let items = planned
            .iter()
            .map(|(reference, prepared, x, y)| {
                prepared
                    .ipc_item(&footprint_id, reference, *x, *y, carried)
                    .with_context(|| format!("failed to prepare {reference}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        c.run_commit("Place footprint array", |c| c.create_items(items))?;

        let mut created = c
            .list_footprints()?
            .into_iter()
            .map(|footprint| (footprint.reference.clone(), footprint))
            .collect::<HashMap<_, _>>();
        let components = planned
            .into_iter()
            .map(|(reference, _, _, _)| {
                let footprint = created.remove(&reference).with_context(|| {
                    format!("committed footprint '{reference}' was not found on the board")
                })?;
                Ok(json!({
                    "reference": reference,
                    "x": footprint.position.x,
                    "y": footprint.position.y
                }))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Ok((components, not_carried)))
    })
    .await?
    {
        Ok(BoardBinding::Bound(Ok(result))) => result,
        Ok(BoardBinding::Bound(Err(refusal))) => return Ok(refusal),
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
    };
    let mut response = json!({ "placed_count": placed.len(), "components": placed });
    if !not_carried.is_empty() {
        response["not_carried"] = json!(not_carried);
    }
    Ok(CallToolResult::json(&response))
}

pub(super) async fn handle_align_components(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let refs = match args["references"].as_array() {
        Some(references) if !references.is_empty() => references,
        _ => {
            let message = "'references' must be a non-empty array.".to_string();
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "references".to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        }
    };
    let references = match refs
        .iter()
        .map(|reference| reference.as_str().map(String::from))
        .collect::<Option<Vec<_>>>()
    {
        Some(references) => references,
        None => {
            let message = "Every reference must be a string.".to_string();
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "references".to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        }
    };
    if let Some(index) = references.iter().position(String::is_empty) {
        return Ok(invalid_arg(
            &format!("references[{index}]"),
            "must not be empty",
        ));
    }
    let axis = args["axis"].as_str().unwrap_or("x").to_string();
    if axis != "x" && axis != "y" {
        let message = "'axis' must be either 'x' or 'y'.".to_string();
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "axis".to_string(),
                reason: message.clone(),
            },
            message,
        ));
    }
    let value = match require_f64(args, "value") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let options = match placement_options(args, "align_components") {
        Ok(options) => options,
        Err(e) => return Ok(e),
    };

    let named = references.clone();
    let requests: Vec<_> = references
        .iter()
        .map(|reference| PoseRequest::Align {
            reference: reference.clone(),
            y: axis == "y",
            value_mm: value,
        })
        .collect();
    let checked = match with_bound_board_ipc_classified(ctx, &board, move |c, document| {
        pcb_copper_check::check_then_apply(
            c,
            document,
            "align_components",
            &requests,
            options,
            |c| {
                c.run_commit("Align footprints", |c| {
                    references
                        .iter()
                        .map(|reference| {
                            let footprint = c.get_footprint(reference)?.ok_or_else(|| {
                                copperpour_ipc::PreflightRefusal::new(
                                    copperpour_ipc::PreflightCause::MissingReferences {
                                        references: vec![reference.clone()],
                                    },
                                    format!("footprint '{reference}' not found"),
                                )
                            })?;
                            let (x, y) = if axis == "y" {
                                (footprint.position.x, value)
                            } else {
                                (value, footprint.position.y)
                            };
                            c.move_footprint(reference, x, y)?;
                            Ok(json!({ "reference": reference, "x": x, "y": y }))
                        })
                        .collect::<anyhow::Result<Vec<_>>>()
                })
            },
        )
        .or_else(|error| {
            refused_commit_result("align_components", "alignment", error).map(Checked::Refused)
        })
    })
    .await?
    {
        Ok(BoardBinding::Bound(checked)) => checked,
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        // Copperpour's own refusal, in the check or inside the commit it
        // then dropped (#240).
        Err(copperpour_ipc::IpcFailure::Preflight(refusal)) => {
            let kind = crate::tools::pcb_board::preflight_refusal_kind(
                "align_components",
                &refusal,
                |reference, _| match named.iter().position(|named| named == reference) {
                    Some(index) => format!("references[{index}]"),
                    None => "references".to_string(),
                },
            );
            return Ok(crate::tools::pcb_board::preflight_refusal_result(
                "alignment",
                &refusal,
                Some(kind),
            ));
        }
        Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
    };
    Ok(match checked {
        Checked::Applied { applied, check } => {
            check.applied_result(json!({ "aligned_count": applied.len(), "components": applied }))
        }
        Checked::Blocked(check) => check.blocked_result("align_components"),
        Checked::DryRun(check) => check.dry_run_result(),
        Checked::Refused(refused) => refused,
    })
}

pub(super) async fn handle_duplicate_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match require_reference(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let new_reference = match require_str(args, "new_reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let ref_ipc = reference.clone();
    let failed = |failure| typed_failure_result("duplicate_component", "reference", failure);
    let src = ipc!(ctx, args, failed, |c, _| {
        let source = c.get_footprint(&ref_ipc)?;
        // The placement below uses a new client without this read's staged state.
        c.check_staged_read("duplicate_component")?;
        source.ok_or_else(|| copperpour_ipc::PreflightRefusal::missing_footprint(&ref_ipc).into())
    });
    if let Some(rejection) = back_side_layer_error(&src.layer) {
        return Ok(rejection);
    }
    let (library_path, source) = match read_footprint_source_or_error(&src.footprint, &board, None)
    {
        Ok(loaded) => loaded,
        Err(refusal) => return Ok(refusal),
    };
    let prepared = match PreparedFootprintPlacement::from_library_for_ipc(
        &source,
        &src.footprint,
        &new_reference,
        Some(&src.value),
        x,
        y,
        src.rotation,
        &src.layer,
    ) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(malformed_library(&library_path, &error)),
    };
    let ipc_reference = new_reference.clone();
    let fp_id = src.footprint.clone();
    let dup_board = board.clone();
    // The refusal here is that the copy's own reference is taken.
    let failed = |failure| typed_failure_result("duplicate_component", "new_reference", failure);
    let (fp, not_carried, open_polygon) = ipc!(ctx, args, failed, |c, _| {
        let (carried, older_kicad) = prepared.resolve_kicad_carried(c)?;
        let item = prepared.ipc_item(&fp_id, &ipc_reference, x, y, carried)?;
        let open_polygon = crate::tools::pcb_footprint_update::sends_open_polygon(&item);
        let fp = c.place_footprint_item(&dup_board, &ipc_reference, item)?;
        let not_carried = prepared.not_carried(older_kicad.as_ref());
        Ok((fp, not_carried, open_polygon))
    });
    let mut response = json!({
        "duplicated_from": reference,
        "new_reference": fp.reference,
        "x": fp.position.x, "y": fp.position.y
    });
    if !not_carried.is_empty() {
        response["not_carried"] = json!(not_carried);
    }
    if open_polygon {
        response["diagnostics"] = json!([crate::tools::pcb_footprint_update::reopen_for_drc_note(
            &fp.reference
        )]);
    }
    Ok(CallToolResult::json(&response))
}
