//! Specctra SES import: plan, candidate DRC, and the undo-bounded live apply.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::cli;
use crate::tools::{
    BoardBinding, ToolContext, extension_is, get_path, with_bound_board_ipc_classified,
};
use anyhow::Context;
use prost::Message;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

fn invalid_specctra_argument(name: &str, reason: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: name.to_string(),
            reason: reason.to_string(),
        },
        format!("Invalid '{name}': {reason}"),
    )
}

/// The typed result for what `parse_import_plan` refused (#1621): a manifest
/// or a session it cannot use is `malformed_file` on that file, and a manifest
/// the live board no longer matches is `stale_target` on the board. Any other
/// failure stays an error.
fn ses_input_refusal(
    error: anyhow::Error,
    board_path: &std::path::Path,
    manifest_path: &std::path::Path,
    ses_path: &std::path::Path,
) -> anyhow::Result<CallToolResult> {
    use crate::specctra_ses::{SesImportInput, SesImportRefusal};

    let SesImportRefusal { input, reason } = error.downcast::<SesImportRefusal>()?;
    let message = format!("Specctra SES import refused: {reason}");
    let kind = match input {
        SesImportInput::Manifest => ToolErrorKind::MalformedFile {
            path: manifest_path.display().to_string(),
            reason,
        },
        SesImportInput::Session => ToolErrorKind::MalformedFile {
            path: ses_path.display().to_string(),
            reason,
        },
        SesImportInput::Board => ToolErrorKind::StaleTarget {
            target: board_path.display().to_string(),
            reason,
        },
    };
    Ok(CallToolResult::error_kind(kind, message))
}

async fn read_specctra_inputs(
    args: &serde_json::Value,
) -> anyhow::Result<Result<(std::path::PathBuf, std::path::PathBuf, String, String), CallToolResult>>
{
    let ses_path = get_path(args, "ses_path")?;
    let manifest_path = get_path(args, "manifest_path")?;
    if !extension_is(&ses_path, "ses") {
        return Ok(Err(invalid_specctra_argument(
            "ses_path",
            "must have the .ses extension",
        )));
    }
    if !manifest_path.is_file() {
        return Ok(Err(invalid_specctra_argument(
            "manifest_path",
            "must name an existing reverse-manifest JSON file",
        )));
    }
    let ses_source = tokio::fs::read_to_string(&ses_path).await?;
    let manifest_source = tokio::fs::read_to_string(&manifest_path).await?;
    Ok(Ok((ses_path, manifest_path, ses_source, manifest_source)))
}

pub(super) async fn handle_plan_specctra_ses_import(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    if !extension_is(&board, "kicad_pcb") {
        return Ok(invalid_specctra_argument(
            "board",
            "must have the .kicad_pcb extension",
        ));
    }
    let (ses_path, manifest_path, ses_source, manifest_source) =
        match read_specctra_inputs(args).await? {
            Ok(inputs) => inputs,
            Err(error) => return Ok(error),
        };
    let board = board
        .canonicalize()
        .with_context(|| format!("resolve board {}", board.display()))?;
    let board_for_ipc = board.clone();
    let result = with_bound_board_ipc_classified(ctx, &board, move |client, document| {
        let before = client.save_document_to_string_in(document.clone())?;
        let plan = match crate::specctra_ses::parse_import_plan(
            &board_for_ipc,
            &before,
            &manifest_source,
            &ses_source,
        ) {
            Ok(plan) => plan,
            Err(error) => {
                return ses_input_refusal(error, &board_for_ipc, &manifest_path, &ses_path)
                    .map(Err)
            }
        };
        let after = client.save_document_to_string_in(document)?;
        if before != after {
            anyhow::bail!("KiCad board changed while the SES import was planned; retry from a stable editor revision");
        }
        Ok(Ok(plan))
    })
    .await?;
    match result {
        Ok(BoardBinding::Bound(Ok(plan))) => Ok(CallToolResult::json(&json!({
            "success": true,
            "method": "strict_dry_run",
            "board": board,
            "source_sha256": plan.source_sha256,
            "session_id": plan.session_id,
            "track_count": plan.tracks.len(),
            "dropped_track_count": plan.dropped_tracks.len(),
            "arc_count": plan.arcs.len(),
            "via_count": plan.vias.len(),
            "preserved_locked_routing": {
                "tracks": plan.locked_track_count,
                "vias": plan.locked_via_count
            },
            "zone_refill": zone_refill(&plan.zones),
            "tracks": plan.tracks,
            "dropped_tracks": plan.dropped_tracks,
            "arcs": plan.arcs,
            "vias": plan.vias,
            "mutated": false
        }))),
        Ok(BoardBinding::Bound(Err(result))) => Ok(result),
        Ok(BoardBinding::Unserved { absence, message }) => {
            Ok(crate::tools::ipc_unserved_result(absence, &message))
        }
        Err(failure) => {
            if let Some((status, message)) = crate::tools::unready_status(&failure) {
                return Ok(crate::tools::ipc_unready_result(
                    "plan_specctra_ses_import",
                    status,
                    message,
                ));
            }
            let reason = failure.message().to_string();
            Ok(CallToolResult::error_kind(
                ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                format!("Specctra SES import refused: {reason}"),
            ))
        }
    }
}

#[derive(Debug)]
struct ApplyEvidence {
    source_sha256: String,
    session_id: String,
    track_count: usize,
    dropped_track_count: usize,
    arc_count: usize,
    via_count: usize,
    created_count: usize,
    preserved_locked_track_count: usize,
    preserved_locked_via_count: usize,
    drc_violations: usize,
    drc_errors: usize,
    drc_warnings: usize,
    drc_findings: Vec<cli::DrcViolation>,
    unconnected_items: usize,
    /// `None` when KiCad did not compare the candidate with a schematic.
    schematic_parity_violations: Option<usize>,
    schematic_parity_diagnostic: Option<String>,
    creepage_skipped: bool,
    zones: Vec<crate::specctra::ManifestZoneCount>,
}

/// What an SES import says about the board's copper zones: it never touches
/// them, so their fills predate its routing. A declared consequence of the
/// import, derived from the manifest's zone inventory, not an observation of
/// the fills (#71, #430).
fn zone_refill(zones: &[crate::specctra::ManifestZoneCount]) -> serde_json::Value {
    let required = !zones.is_empty();
    json!({
        "required": required,
        "zones": zones,
        "remedy": required.then_some(
            concat!("the import does not refill zones: ", zone_refill_remedy!(steps))
        )
    })
}

fn created_route_item_ids(items: &[prost_types::Any]) -> anyhow::Result<Vec<String>> {
    use copperpour_ipc::proto::kiapi::board::types::{Arc, Track, Via};

    let mut ids = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let id = if item.type_url.ends_with("kiapi.board.types.Track") {
            Track::decode(item.value.as_slice())?.id
        } else if item.type_url.ends_with("kiapi.board.types.Arc") {
            Arc::decode(item.value.as_slice())?.id
        } else if item.type_url.ends_with("kiapi.board.types.Via") {
            Via::decode(item.value.as_slice())?.id
        } else {
            anyhow::bail!(
                "KiCad returned unexpected created item type '{}' at index {index}",
                item.type_url
            );
        }
        .with_context(|| format!("KiCad returned created route item {index} without a KIID"))?
        .value;
        if id.is_empty() {
            anyhow::bail!("KiCad returned created route item {index} with an empty KIID");
        }
        ids.push(id);
    }
    if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        anyhow::bail!("KiCad returned duplicate KIIDs for created route items");
    }
    Ok(ids)
}

pub(super) async fn handle_apply_specctra_ses(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    use crate::mcp::handler::ToolFailureCapture;
    use copperpour_ipc::client::{CommitBlocked, IpcOutcomeUnknown, ItemRejection};

    let board = get_path(args, "board")?;
    let candidate = get_path(args, "candidate_output_path")?;
    if !extension_is(&board, "kicad_pcb") {
        return Ok(invalid_specctra_argument(
            "board",
            "must have the .kicad_pcb extension",
        ));
    }
    if !extension_is(&candidate, "kicad_pcb") {
        return Ok(invalid_specctra_argument(
            "candidate_output_path",
            "must have the .kicad_pcb extension",
        ));
    }
    let skip_creepage = match args.get("skip_creepage") {
        None => false,
        Some(value) => match value.as_bool() {
            Some(skip) => skip,
            None => {
                return Ok(invalid_specctra_argument(
                    "skip_creepage",
                    "must be a boolean",
                ));
            }
        },
    };
    if candidate.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![candidate.display().to_string()],
            },
            format!(
                "Specctra import is non-destructive; candidate already exists: {}",
                candidate.display()
            ),
        ));
    }
    let nothing_done = "Nothing was imported.";
    if let Some(refusal) = crate::tools::cli_refusal::output_folder_refusal(
        "candidate_output_path",
        &candidate,
        nothing_done,
    )? {
        return Ok(refusal);
    }
    let (ses_path, manifest_path, ses_source, manifest_source) =
        match read_specctra_inputs(args).await? {
            Ok(inputs) => inputs,
            Err(error) => return Ok(error),
        };
    let board = board
        .canonicalize()
        .with_context(|| format!("resolve board {}", board.display()))?;
    let board_for_ipc = board.clone();
    let candidate_for_ipc = candidate.clone();
    let cli_path = ctx.config.kicad_cli.clone();
    let runtime = tokio::runtime::Handle::current();

    let result = with_bound_board_ipc_classified(ctx, &board, move |client, document| {
        let refused = |result| Err((result, ToolFailureCapture::Default));
        let uncertain = |reason: &str| {
            Err((crate::tools::ipc_uncertain_result(reason), ToolFailureCapture::ReportUncertain))
        };
        let open_boards = client.get_open_board_paths()?;
        if open_boards.len() != 1 {
            anyhow::bail!(
                "atomic SES import requires exactly one PCB open in KiCad, got {} ({})",
                open_boards.len(),
                open_boards
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let before = client.save_document_to_string_in(document.clone())?;
        let plan = match crate::specctra_ses::parse_import_plan(
            &board_for_ipc,
            &before,
            &manifest_source,
            &ses_source,
        ) {
            Ok(plan) => plan,
            Err(error) => {
                return ses_input_refusal(error, &board_for_ipc, &manifest_path, &ses_path)
                    .map(refused)
            }
        };

        use copperpour_ipc::proto::kiapi::common::types::KiCadObjectType as ObjectType;
        let existing_tracks = client.get_items_in(document.clone(), ObjectType::KotPcbTrace)?;
        let existing_arcs = client.get_items_in(document.clone(), ObjectType::KotPcbArc)?;
        let existing_vias = client.get_items_in(document.clone(), ObjectType::KotPcbVia)?;
        if existing_tracks.len() != plan.locked_track_count
            || !existing_arcs.is_empty()
            || existing_vias.len() != plan.locked_via_count
        {
            anyhow::bail!(
                "live locked-routing inventory changed: manifest has {} track(s)/{} via(s), IPC read {} track(s)/{} arc(s)/{} via(s)",
                plan.locked_track_count,
                plan.locked_via_count,
                existing_tracks.len(),
                existing_arcs.len(),
                existing_vias.len()
            );
        }
        let net_codes = client
            .get_nets_in(document.clone())?
            .into_iter()
            .map(|net| (net.name, net.netcode))
            .collect::<BTreeMap<_, _>>();
        let mut items = Vec::with_capacity(plan.tracks.len() + plan.arcs.len() + plan.vias.len());
        for track in &plan.tracks {
            copperpour_ipc::builders::try_layer_from_name(&track.layer)?;
            let net_code = *net_codes
                .get(&track.net_name)
                .with_context(|| format!("live board has no net '{}'", track.net_name))?;
            let item = copperpour_ipc::builders::build_track(
                &track.net_name,
                net_code,
                &track.layer,
                track.width_mm,
                track.x1_mm,
                track.y1_mm,
                track.x2_mm,
                track.y2_mm,
            );
            items.push(copperpour_ipc::builders::pack_any(
                &item,
                "kiapi.board.types.Track",
            ));
        }
        for arc in &plan.arcs {
            copperpour_ipc::builders::try_layer_from_name(&arc.layer)?;
            let net_code = *net_codes
                .get(&arc.net_name)
                .with_context(|| format!("live board has no net '{}'", arc.net_name))?;
            let item = copperpour_ipc::builders::build_track_arc(
                &arc.net_name, net_code, &arc.layer, arc.width_mm,
                arc.start_x_mm, arc.start_y_mm, arc.mid_x_mm, arc.mid_y_mm,
                arc.end_x_mm, arc.end_y_mm,
            );
            items.push(copperpour_ipc::builders::pack_any(&item, "kiapi.board.types.Arc"));
        }
        for via in &plan.vias {
            let net_code = *net_codes
                .get(&via.net_name)
                .with_context(|| format!("live board has no net '{}'", via.net_name))?;
            let item = copperpour_ipc::builders::build_via(
                &via.net_name,
                net_code,
                via.x_mm,
                via.y_mm,
                via.drill_mm,
                via.size_mm,
            );
            items.push(copperpour_ipc::builders::pack_any(
                &item,
                "kiapi.board.types.Via",
            ));
        }
        let stable = client.save_document_to_string_in(document.clone())?;
        if stable != before {
            anyhow::bail!("KiCad board changed while route items were prepared; retry from a stable editor revision");
        }
        let expected_count = items.len();
        let created_ids = match client.run_commit("Import Freerouting SES", |client| {
            let created = client.create_items_in_returning(document.clone(), items)?;
            if created.len() != expected_count {
                anyhow::bail!(
                    "KiCad returned {} created items for {} planned route primitives",
                    created.len(),
                    expected_count
                );
            }
            created_route_item_ids(&created)
        }) {
            Ok(ids) => ids,
            Err(error) if error.is::<CommitBlocked>() => {
                return Ok(refused(crate::tools::ipc_uncertain_result(&format!("{error:#}"))));
            }
            Err(error) if error.is::<IpcOutcomeUnknown>() && !error.is::<ItemRejection>() => {
                return Ok(uncertain(&format!("{error:#}")));
            }
            Err(error) => return Err(error),
        };

        // KiCad 10 publishes neither GetItems nor SaveDocumentToString changes
        // while a commit is open. End the single user-visible undo transaction,
        // then validate the exact live inventory and serialized candidate. If
        // any post-commit gate fails, delete only the KIIDs returned by
        // CreateItems in a compensating transaction and prove the original
        // serialized board was restored.
        let operation = (|| {
            let read_tracks = client.get_items_in(document.clone(), ObjectType::KotPcbTrace)?;
            let read_arcs = client.get_items_in(document.clone(), ObjectType::KotPcbArc)?;
            let read_vias = client.get_items_in(document.clone(), ObjectType::KotPcbVia)?;
            if read_tracks.len() != plan.locked_track_count + plan.tracks.len()
                || read_arcs.len() != plan.arcs.len()
                || read_vias.len() != plan.locked_via_count + plan.vias.len()
            {
                anyhow::bail!(
                    "post-commit IPC read-back mismatch: expected {} tracks/{} arcs/{} vias, read {} tracks/{} arcs/{} vias",
                    plan.locked_track_count + plan.tracks.len(),
                    plan.arcs.len(),
                    plan.locked_via_count + plan.vias.len(),
                    read_tracks.len(), read_arcs.len(), read_vias.len()
                );
            }
            let candidate_source = client.save_document_to_string_in(document.clone())?;
            copperpour_sexp::write_new_atomic(&candidate_for_ipc, &candidate_source)
                .with_context(|| format!("create candidate {}", candidate_for_ipc.display()))?;
            // Under the source project's netclasses and custom rules: on its
            // own, the candidate would be checked against KiCad's defaults (#312).
            let drc = runtime.block_on(cli::run_drc_as_project(
                &cli_path,
                &candidate_for_ipc,
                &board_for_ipc,
                skip_creepage,
            ))?;
            let drc_errors = drc.all().filter(|v| v.severity == "error").count();
            let drc_warnings = drc.all().filter(|v| v.severity == "warning").count();
            let mut drc_findings: Vec<cli::DrcViolation> = drc.all().cloned().collect();
            drc_findings.sort_by(|a, b| {
                crate::tools::severity_rank(&b.severity)
                    .cmp(&crate::tools::severity_rank(&a.severity))
            });
            Ok(ApplyEvidence {
                source_sha256: plan.source_sha256.clone(),
                session_id: plan.session_id.clone(),
                track_count: plan.tracks.len(),
                dropped_track_count: plan.dropped_tracks.len(),
                arc_count: plan.arcs.len(),
                via_count: plan.vias.len(),
                created_count: created_ids.len(),
                preserved_locked_track_count: plan.locked_track_count,
                preserved_locked_via_count: plan.locked_via_count,
                drc_violations: drc.violations.len(),
                drc_errors,
                drc_warnings,
                drc_findings,
                unconnected_items: drc.unconnected_items.as_ref().map_or(0, Vec::len),
                schematic_parity_violations: drc.schematic_parity.as_ref().map(Vec::len),
                schematic_parity_diagnostic: drc.schematic_parity_diagnostic,
                creepage_skipped: drc.creepage_skipped,
                zones: plan.zones.clone(),
            })
        })();
        match operation {
            Ok(evidence) => Ok(Ok(evidence)),
            Err(error) => {
                let rollback = client.run_commit("Rollback failed Freerouting SES import", |client| {
                    client.delete_items_in(document.clone(), created_ids.clone())
                });
                if let Err(rollback_error) = rollback {
                    let reason = format!(
                        "SES import failed ({error:#}); compensating deletion also failed ({rollback_error:#})"
                    );
                    let typed = copperpour_ipc::IpcFailure::from_error(rollback_error);
                    if matches!(typed, copperpour_ipc::IpcFailure::ItemRejected { .. }) {
                        let mut recovery = crate::tools::ipc_recovery::for_ipc_outcome_unknown(&reason);
                        // This describes the cleanup commit, not the already-published import.
                        recovery.evidence["compensating_deletion"] =
                            crate::tools::ipc_recovery::for_ipc_failure(&typed).evidence;
                        return Ok(refused(crate::tools::ipc_uncertain_result_with_recovery(&reason, recovery)));
                    }
                    if matches!(typed, copperpour_ipc::IpcFailure::Uncertain(_)) {
                        return Ok(uncertain(&reason));
                    }
                    anyhow::bail!(reason);
                }
                let restored = client.save_document_to_string_in(document.clone())?;
                if restored != before {
                    anyhow::bail!(
                        "SES import failed ({error}); compensating deletion completed but the live board did not return to its exact pre-import serialization"
                    );
                }
                if candidate_for_ipc.exists() {
                    std::fs::remove_file(&candidate_for_ipc).with_context(|| {
                        format!(
                            "SES import failed ({error}); also failed to remove candidate {}",
                            candidate_for_ipc.display()
                        )
                    })?;
                }
                if let Some(read) = error.downcast_ref::<IpcOutcomeUnknown>() {
                    anyhow::bail!("{}; compensating deletion restored the pre-import board", read.read_failure());
                }
                Err(error)
            }
        }
    })
    .await?;

    match result {
        Ok(BoardBinding::Bound(Ok(evidence))) => {
            const DRC_FINDINGS_LIMIT: usize = 50;
            let bounded =
                crate::tools::BoundedList::new(&evidence.drc_findings, DRC_FINDINGS_LIMIT);
            Ok(CallToolResult::json(&json!({
                "success": true,
                "method": "strict_atomic_kicad_ipc_import",
                "board": board,
                "candidate_output_path": candidate,
                "source_overwritten": false,
                "undo_description": "Import Freerouting SES",
                "source_sha256": evidence.source_sha256,
                "session_id": evidence.session_id,
                "track_count": evidence.track_count,
                "dropped_track_count": evidence.dropped_track_count,
                "arc_count": evidence.arc_count,
                "via_count": evidence.via_count,
                "created_count": evidence.created_count,
                "preserved_locked_routing": {
                    "tracks": evidence.preserved_locked_track_count,
                    "vias": evidence.preserved_locked_via_count
                },
                "ipc_readback": "exact_count_match",
                "drc": {
                    "clean": evidence.drc_errors == 0
                        && evidence.unconnected_items == 0
                        && evidence.schematic_parity_violations == Some(0),
                    "errors": evidence.drc_errors,
                    "warnings": evidence.drc_warnings,
                    "violations": evidence.drc_violations,
                    "unconnected_items": evidence.unconnected_items,
                    "schematic_parity_violations": evidence.schematic_parity_violations,
                    "schematic_parity_diagnostic": evidence.schematic_parity_diagnostic,
                    "shown": bounded.shown,
                    "truncated": bounded.truncated,
                    "findings": bounded
                        .items
                        .iter()
                        .map(crate::tools::drc::drc_finding_json)
                        .collect::<Vec<_>>(),
                    "project_rules_applied": true,
                    "creepage_skipped": evidence.creepage_skipped
                },
                "zone_refill": zone_refill(&evidence.zones)
            })))
        }
        Ok(BoardBinding::Bound(Err((result, capture)))) => {
            capture.apply_to_current_call();
            Ok(result)
        }
        Ok(BoardBinding::Unserved { absence, message }) => {
            Ok(crate::tools::ipc_unserved_result(absence, &message))
        }
        Err(failure @ copperpour_ipc::IpcFailure::ItemRejected { .. }) => {
            Ok(crate::tools::ipc_failure_result(failure))
        }
        Err(failure) => {
            if let Some((status, message)) = crate::tools::unready_status(&failure) {
                return Ok(crate::tools::ipc_unready_result(
                    "apply_specctra_ses",
                    status,
                    message,
                ));
            }
            let reason = failure.message().to_string();
            Ok(CallToolResult::error_kind(
                ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                format!("Specctra SES import refused or rolled back: {reason}"),
            ))
        }
    }
}

#[cfg(test)]
#[path = "tests/specctra_live_undo_test.rs"]
mod specctra_live_undo_test;

#[cfg(all(test, unix))]
#[path = "tests/apply_specctra_ses_candidate_drc_tests.rs"]
mod apply_specctra_ses_candidate_drc_tests;
