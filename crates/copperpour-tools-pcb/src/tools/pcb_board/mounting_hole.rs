//! Mounting-hole (NPTH footprint) creation on the file and live paths.

use super::write_gate::{attempt_ipc_write, BoardWrite};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{get_path, require_f64, ToolContext};
use copperpour_sexp::writer::new_uuid;
use serde_json::json;
use std::path::Path;

/// Every unplated mounting-hole footprint KiCad 10 ships in `MountingHole.pretty`
/// without a pad, keyed by drill diameter, spelled exactly as the library
/// spells it (#462).
///
/// Two conventions coexist in that library and neither is derivable from the
/// number: round sizes are `MountingHole_3mm` (no `.0`), metric-clearance
/// sizes carry the screw (`MountingHole_3.2mm_M3`), and a plain
/// `MountingHole_3.2mm` does not exist at all. Formatting the drill as
/// `{:.1}mm` wrote a name for the default call and for every integer size
/// that no stock KiCad resolves. Where a drill has both a plain and a screw
/// variant (2.7 mm), the plain one is used: the caller named a hole, not a
/// screw.
///
/// `every_shipped_name_exists_in_the_installed_library` checks this table
/// against the installed KiCad when one is present.
pub(super) const MOUNTING_HOLE_NAMES: &[(f64, &str)] = &[
    (2.0, "MountingHole_2mm"),
    (2.1, "MountingHole_2.1mm"),
    (2.2, "MountingHole_2.2mm_M2"),
    (2.5, "MountingHole_2.5mm"),
    (2.7, "MountingHole_2.7mm"),
    (3.0, "MountingHole_3mm"),
    (3.2, "MountingHole_3.2mm_M3"),
    (3.5, "MountingHole_3.5mm"),
    (3.7, "MountingHole_3.7mm"),
    (4.0, "MountingHole_4mm"),
    (4.3, "MountingHole_4.3mm_M4"),
    (4.5, "MountingHole_4.5mm"),
    (5.0, "MountingHole_5mm"),
    (5.3, "MountingHole_5.3mm_M5"),
    (5.5, "MountingHole_5.5mm"),
    (6.0, "MountingHole_6mm"),
    (6.4, "MountingHole_6.4mm_M6"),
    (6.5, "MountingHole_6.5mm"),
    (8.4, "MountingHole_8.4mm_M8"),
];

#[derive(Clone)]
pub(super) struct MountingHoleSpec {
    pub(super) drill_diameter_mm: f64,
    pub(super) reference: String,
    pub(super) lib_id: String,
}

impl MountingHoleSpec {
    pub(super) fn new(drill_diameter_mm: f64, reference: String) -> Option<Self> {
        mounting_hole_lib_id(drill_diameter_mm).map(|lib_id| Self {
            drill_diameter_mm,
            reference,
            lib_id,
        })
    }
}

/// Library identifier a mounting hole is placed under, or `None` when KiCad 10
/// ships no footprint for that drill. Shared by the IPC and file paths so the
/// two cannot drift.
pub(super) fn mounting_hole_lib_id(drill_diameter_mm: f64) -> Option<String> {
    MOUNTING_HOLE_NAMES
        .iter()
        .find(|(drill, _)| (drill - drill_diameter_mm).abs() < 1e-6)
        .map(|(_, name)| format!("MountingHole:{name}"))
}

/// Structured refusal for a drill KiCad ships no mounting hole for. Writing a
/// name that does not resolve was the defect; the alternative is to say so
/// before touching the board.
pub(super) fn mounting_hole_refusal(drill_diameter_mm: f64) -> CallToolResult {
    let shipped = MOUNTING_HOLE_NAMES
        .iter()
        .map(|(drill, _)| format!("{drill}"))
        .collect::<Vec<_>>()
        .join(", ");
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::InvalidArgument {
            field: "drill_diameter".to_string(),
            reason: format!(
                "KiCad 10 ships no MountingHole footprint for a {drill_diameter_mm} mm drill; shipped \
                 drills are {shipped} mm"
            ),
        },
        format!(
            "No stock KiCad mounting hole has a {drill_diameter_mm} mm drill, so a footprint under that \
             name would not resolve. Shipped drill sizes: {shipped} mm. Nothing was written."
        ),
    )
}

/// Pad diameter of a `drill_d` mounting hole: equal to the drill, as KiCad's
/// own plain `MountingHole_*` footprints are — an unplated hole with no
/// annulus. The old `drill + 0.5` annulus matched no library footprint, so a
/// hole placed under a library name disagreed with that library's pad.
pub(super) fn mounting_hole_pad_size(drill_diameter_mm: f64) -> f64 {
    drill_diameter_mm
}

/// The `Library:Footprint` id the board file carries for `reference`, read
/// back from the saved text rather than echoed from the request.
pub(super) fn written_footprint_lib_id(
    content: &str,
    reference: &str,
) -> anyhow::Result<Option<String>> {
    let tree = copperpour_sexp::parse_sexp(content)?;
    let matches = tree
        .find_all("footprint")
        .into_iter()
        .filter_map(|fp| {
            let named = fp.find_all("property").into_iter().any(|property| {
                property.get(1).and_then(|n| n.as_str()) == Some("Reference")
                    && property.get(2).and_then(|n| n.as_str()) == Some(reference)
            });
            if named {
                fp.get(1).and_then(|n| n.as_str()).map(str::to_string)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [] => Ok(None),
        [lib_id] => Ok(Some(lib_id.clone())),
        _ => anyhow::bail!("footprint reference '{reference}' is ambiguous after placement"),
    }
}

pub(super) fn insert_mounting_hole_file(
    board_path: &Path,
    spec: &MountingHoleSpec,
    prepared: &crate::tools::pcb_components::PreparedFootprintPlacement,
) -> Result<String, CallToolResult> {
    if let Err(error) = prepared.insert_into_board(board_path) {
        if error.to_string().contains("already exists on the board") {
            return Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "reference".to_string(),
                    reason: format!(
                        "footprint reference '{}' already exists on the board",
                        spec.reference
                    ),
                },
                format!(
                    "Footprint reference '{}' already exists on the board. Nothing was written.",
                    spec.reference
                ),
            ));
        }
        if let Some(path) = crate::tools::readback_mismatch_path(&error) {
            return Err(crate::tools::readback_mismatch_result(
                path,
                "add_mounting_hole",
            ));
        }
        if let Some(refusal) = crate::tools::sexp_read_refusal_in_chain(
            &error,
            board_path,
            "Board file",
            "Cannot read board",
        ) {
            return Err(refusal);
        }
        let kind = match error.downcast_ref::<copperpour_sexp::SexpError>() {
            Some(copperpour_sexp::SexpError::Conflict { path, .. }) => ToolErrorKind::Conflict {
                paths: vec![path.display().to_string()],
            },
            Some(copperpour_sexp::SexpError::Parse { .. }) => ToolErrorKind::MalformedFile {
                path: board_path.display().to_string(),
                reason: format!("{error:#}"),
            },
            _ => ToolErrorKind::HandlerError {
                reason: format!("{error:#}"),
            },
        };
        return Err(CallToolResult::error_kind(
            kind,
            format!(
                "Could not add mounting hole {} to {}: {error:#}",
                spec.reference,
                board_path.display()
            ),
        ));
    }

    verify_mounting_hole_readback(board_path, &spec.reference)
}

pub(super) fn verify_mounting_hole_readback(
    board_path: &Path,
    reference: &str,
) -> Result<String, CallToolResult> {
    let written = match std::fs::read_to_string(board_path) {
        Ok(written) => written,
        Err(error) => {
            let message = format!(
                "Mounting hole {reference} was committed but {} could not be read back: {error}",
                board_path.display()
            );
            return Err(CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: "add_mounting_hole".to_string(),
                    path: board_path.display().to_string(),
                    reason: format!("could not read back after commit: {error}"),
                },
                message,
            ));
        }
    };
    match written_footprint_lib_id(&written, reference) {
        Ok(Some(lib_id)) => Ok(lib_id),
        Ok(None) => Err(CallToolResult::error_kind(
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "add_mounting_hole".to_string(),
                path: board_path.display().to_string(),
                reason: format!("mounting hole '{reference}' is absent from readback"),
            },
            format!(
                "Mounting hole {reference} was committed but is absent from readback of {}",
                board_path.display()
            ),
        )),
        Err(error) => Err(CallToolResult::error_kind(
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "add_mounting_hole".to_string(),
                path: board_path.display().to_string(),
                reason: format!("readback was ambiguous: {error:#}"),
            },
            format!(
                "Mounting hole {reference} was committed but readback from {} was ambiguous: {error:#}",
                board_path.display()
            ),
        )),
    }
}

/// Footprint-local Y offset of the Reference/Value text of a mounting hole.
pub(super) fn mounting_hole_text_offset(drill_diameter_mm: f64) -> f64 {
    drill_diameter_mm + 1.5
}

/// The single NPTH pad of a mounting hole, in footprint-local coordinates —
/// the IPC-path equivalent of the `(pad "" np_thru_hole …)` node that
/// [`format_npth_footprint`] writes.
pub(super) fn mounting_hole_pad(drill_diameter_mm: f64) -> copperpour_ipc::IpcPadDefinition {
    let pad_size = mounting_hole_pad_size(drill_diameter_mm);
    copperpour_ipc::IpcPadDefinition {
        number: String::new(),
        pad_type: "np_thru_hole".to_string(),
        shape: "circle".to_string(),
        x: 0.0,
        y: 0.0,
        rotation: 0.0,
        size_x: pad_size,
        size_y: pad_size,
        drill_x: Some(drill_diameter_mm),
        drill_y: Some(drill_diameter_mm),
        drill_oval: false,
        layers: vec!["*.Cu".to_string(), "*.Mask".to_string()],
        roundrect_ratio: 0.0,
        metadata: Default::default(),
        custom: None,
    }
}

pub(super) fn format_npth_footprint(x: f64, y: f64, spec: &MountingHoleSpec) -> String {
    let fp_uuid = new_uuid();
    let ref_uuid = new_uuid();
    let val_uuid = new_uuid();
    let pad_uuid = new_uuid();
    let pad_size = mounting_hole_pad_size(spec.drill_diameter_mm);
    let reference = &spec.reference;
    let lib_id = &spec.lib_id;
    let drill_diameter_mm = spec.drill_diameter_mm;
    format!(
        "\n  (footprint \"{lib_id}\"\n    \
         (layer \"F.Cu\")\n    (at {x} {y})\n    \
         (attr exclude_from_pos_files)\n    \
         (property \"Reference\" \"{reference}\"\n      (at 0 {offset} 0)\n      (layer \"F.SilkS\")\n      (uuid \"{ref_uuid}\")\n    )\n    \
         (property \"Value\" \"MountingHole\"\n      (at 0 -{offset} 0)\n      (layer \"F.Fab\")\n      (uuid \"{val_uuid}\")\n    )\n    \
         (pad \"\" np_thru_hole circle (at 0 0) (size {pad_size} {pad_size})\n      \
         (drill {drill_diameter_mm})\n      (layers \"*.Cu\" \"*.Mask\")\n      (uuid \"{pad_uuid}\")\n    )\n    \
         (uuid \"{fp_uuid}\")\n  )",
        offset = mounting_hole_text_offset(drill_diameter_mm)
    )
}

pub(super) async fn handle_add_mounting_hole(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let drill_diameter_mm = args["drill_diameter"].as_f64().unwrap_or(3.2);
    let reference = args["reference"].as_str().unwrap_or("H1").to_string();

    // The name must be one stock KiCad resolves (#462). A drill with no
    // shipped footprint is refused here, before any transport is dialled or
    // any byte written.
    let Some(spec) = MountingHoleSpec::new(drill_diameter_mm, reference) else {
        return Ok(mounting_hole_refusal(drill_diameter_mm));
    };

    // Prefer KiCad's own footprint. When `MountingHole.pretty` resolves from
    // this machine (project or global fp-lib-table, or a discovered install),
    // the hole placed is that library footprint — pads, courtyard, comments
    // layer circle and all — exactly as `place_component` would place it, so
    // the name and the geometry are KiCad's and `lib_footprint_mismatch` has
    // nothing to say. Without a resolvable library, Copperpour's own NPTH
    // geometry is written under the same shipped name and the response says
    // so.
    let library_source =
        crate::tools::pcb_components::resolve_footprint_file(&spec.lib_id, &board_path)
            .ok()
            .and_then(|path| {
                std::fs::read_to_string(&path)
                    .ok()
                    .map(|source| (path, source))
            });
    let geometry = if library_source.is_some() {
        "library"
    } else {
        "inline"
    };
    let text_offset = mounting_hole_text_offset(spec.drill_diameter_mm);
    let prepared = match &library_source {
        Some((library_path, source)) => {
            match crate::tools::pcb_components::PreparedFootprintPlacement::from_library(
                source,
                &spec.lib_id,
                &spec.reference,
                None,
                x,
                y,
                0.0,
                "F.Cu",
                board_path.parent(),
            ) {
                Ok(prepared) => prepared,
                Err(error) => {
                    let message = error.to_string();
                    return Ok(CallToolResult::error_kind(
                        ToolErrorKind::MalformedFile {
                            path: library_path.display().to_string(),
                            reason: message.clone(),
                        },
                        message,
                    ));
                }
            }
        }
        None => crate::tools::pcb_components::PreparedFootprintPlacement::from_inline(
            "MountingHole".to_string(),
            vec![mounting_hole_pad(spec.drill_diameter_mm)],
            Vec::new(),
            copperpour_ipc::IpcFieldPlacement {
                reference_at: Some((0.0, text_offset, 0.0)),
                value_at: Some((0.0, -text_offset, 0.0)),
            },
            format_npth_footprint(x, y, &spec),
        ),
    };
    let geometry_note = (geometry == "inline").then(|| {
        format!(
            "KiCad's MountingHole library was not resolvable from this machine, so Copperpour's \
             own unplated-hole geometry was placed under the shipped name {}; KiCad may \
             report lib_footprint_mismatch until the footprint is updated from the library",
            spec.lib_id
        )
    });

    // A mounting hole is a footprint, so the same rule as every other
    // board-mutating tool applies (see `attempt_ipc_write`): the request must
    // name the board KiCAD has open, and only an IPC transport that was never
    // reached may fall back to editing the file.
    let requested_board = board_path.clone();
    let lib_id_ipc = spec.lib_id.clone();
    let reference_ipc = spec.reference.clone();
    let prepared_ipc = prepared.clone();
    let attempt = attempt_ipc_write(ctx, &board_path, "mounting hole", move |c| {
        let (carried, older_kicad) = prepared_ipc.resolve_kicad_carried(c)?;
        let item = prepared_ipc.ipc_item(&lib_id_ipc, &reference_ipc, x, y, carried)?;
        let fp = c.place_footprint_item(&requested_board, &reference_ipc, item)?;
        Ok((fp, older_kicad))
    })
    .await?;

    match attempt {
        BoardWrite::Ipc((fp, older_kicad)) => {
            let mut response = json!({
                "reference": fp.reference, "x": fp.position.x, "y": fp.position.y,
                "drill_diameter": spec.drill_diameter_mm, "footprint": fp.footprint,
                "geometry": geometry,
                "geometry_note": geometry_note,
                "source": "ipc"
            });
            let not_carried = prepared.not_carried(older_kicad.as_ref());
            if !not_carried.is_empty() {
                response["not_carried"] = json!(not_carried);
            }
            Ok(CallToolResult::json(&response))
        }
        BoardWrite::Refused(err) => Ok(err),
        BoardWrite::File(reason) => {
            // No live KiCad now, and this board was not observed live during
            // the current server session: use the guarded file path.
            // Duplicate-reference rejection, atomic insertion, and identity-
            // bound readback are one operation for both library and inline
            // geometry.
            let footprint = match insert_mounting_hole_file(&board_path, &spec, &prepared) {
                Ok(footprint) => footprint,
                Err(result) => return Ok(result),
            };

            Ok(CallToolResult::json(&json!({
                "reference": spec.reference, "x": x, "y": y,
                "drill_diameter": spec.drill_diameter_mm,
                "footprint": footprint,
                "geometry": geometry,
                "geometry_note": geometry_note,
                "source": "file",
                "fallback_reason": reason.evidence(),
                "warning": reason.warning()
            })))
        }
    }
}
