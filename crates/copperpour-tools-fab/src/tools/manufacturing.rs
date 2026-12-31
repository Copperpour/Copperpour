//! `manufacturing` toolset — Design-to-fab pipeline: export packages, cost estimation, validation.
//!
//! Orchestrates gerber export, BOM generation, and pick-and-place file creation
//! into a single manufacturing-ready package for a specific fab house.

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{ToolContext, ToolDef, get_path, invalid_arg};
use anyhow::Context;
use serde_json::json;
use std::path::PathBuf;
use tracing::{debug, error, info};

use super::{cli, pcb_export};

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    let mut tools = vec![
        tool!(
            "export_manufacturing_package",
            "Generate ALL files needed for PCB fabrication and assembly in one call: \
             Gerbers, drill files, BOM (fab-house format), and pick-and-place positions. \
             Targets a specific fab house (JLCPCB, PCBWay, etc.). JLCPCB assembly requires the exact board open in KiCad with IPC enabled; native pad midpoints and board exports use one stable live snapshot, while non-JLCPCB or fabrication-only exports read the saved .kicad_pcb on disk (unsaved KiCad editor changes are excluded). Schematic BOM and sibling .kicad_pro settings always come from saved files on disk; every response reports per-domain provenance (`sources` and `source_evidence`). \
             The JLCPCB placement evidence is written whole beside the CPL, at `placement_orientation.evidence_path`; the response counts its lists and shows the first `limit` applied corrections. \
             For JLCPCB, a part fitted by hand (footprint attribute exclude_from_pos_files, not DNP) leaves the BOM as it leaves the CPL, and is listed in BOM-hand-fitted-<board>.csv for purchase. \
             Files already in output_dir or its gerbers folder that this run did not write stay there; `warnings` counts them and names up to 20.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "schematic": { "type": "string", "description": "Path to the root .kicad_sch file, for the BOM. Required when include_assembly is true, which is the default" },
                    "output_dir": { "type": "string", "description": "Directory to write all output files" },
                    "fab_house": {
                        "type": "string",
                        "description": "Target manufacturer, in any case: 'jlcpcb' (default), 'pcbway', 'oshpark'. Any other value, 'generic' included, gets the generic profile, with assembly files in KiCad's native format, and a package's `summary` says so",
                        "default": "jlcpcb"
                    },
                    "include_assembly": {
                        "type": "boolean",
                        "description": "Include BOM + pick-and-place files for SMT assembly. Pass false for a fabrication-only package, which needs no schematic",
                        "default": true
                    },
                    "bom_fields": {
                        "type": "string",
                        "description": "Ordered, comma-separated BOM columns, e.g. 'Reference,Value,Footprint,MPN,${QUANTITY}'. Any schematic field name works — this is how MPN/LCSC columns reach the fab. Omit for KiCAD's default Reference,Value,Footprint,QUANTITY,DNP."
                    },
                    "bom_labels": {
                        "type": "string",
                        "description": "Ordered, comma-separated BOM column headings matching 'bom_fields'. Omit to label each column with its field name."
                    },
                    "bom_group_by": {
                        "type": "string",
                        "description": "Comma-separated fields whose matching references collapse into one BOM row, e.g. 'Value,Footprint'."
                    },
                    "gerber_layers": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Exact Gerber layers. Omit or pass [] to auto-select enabled copper, F/B.Mask, F/B.SilkS, and Edge.Cuts while excluding documentation layers."
                    },
                    "subtract_soldermask": {
                        "type": "boolean",
                        "description": "Clear the silkscreen wherever the solder mask is open, so none prints on pads (KiCad's \"Subtract soldermask from silkscreen\"). Only the silkscreen files change. The setting saved in the board is not used",
                        "default": false
                    },
                    "position_side": {
                        "type": "string",
                        "enum": ["front", "back", "both"],
                        "description": "Board side(s) in the assembly position file.",
                        "default": "both"
                    },
                    "position_units": {
                        "type": "string",
                        "enum": ["mm", "in"],
                        "description": "Coordinate units in the assembly position file. JLCPCB assembly requires 'mm'.",
                        "default": "mm"
                    },
                    "jlcpcb_cpl_corrections_path": {
                        "type": "string",
                        "description": "Optional path to a versioned JLCPCB CPL correction-policy JSON file, kept with the project (format and example: docs/JLCPCB_CPL_CORRECTIONS.md). Exact designator overrides take highest precedence, then project footprint rules, then built-in rules. Used only with fab_house 'jlcpcb', in any case, and include_assembly true."
                    },
                    "limit": { "type": "integer", "minimum": 0, "description": "Maximum applied CPL corrections to list; the evidence file holds them all", "default": 50 }
                },
                "required": ["board", "output_dir"]
            }),
            |args, ctx| async move { handle_export_manufacturing_package(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
        tool!(
            "validate_for_manufacturing",
            "Pre-flight check before ordering: verifies the design is ready for the target \
             fab house. Reads the saved .kicad_pcb file on disk and runs KiCad's DRC on that \
             saved snapshot (unsaved KiCad editor changes are excluded), checks board outline, \
             design rules, footprints, and routing evidence, and reports provenance. The \
             minimum track width set in the .kicad_pro beside the board is compared with the \
             fab's; a warning says when it could not be read. Returns \
             NOT READY — never READY — if \
             DRC reports errors or could not be run, so a READY verdict always rests on \
             evidence rather than on an absence of findings. The DRC summary names the \
             checks KiCad's report lists as ignored, as run_drc does. The response lists \
             the first `limit` issues, `issues_count` all of them; `output` writes the whole response \
             to a file.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "fab_house": {
                        "type": "string",
                        "description": "Target manufacturer, in any case: 'jlcpcb' (default), 'pcbway', 'oshpark'. JLCPCB's minimum track width is its 1 oz figure for the board's copper layer count; heavier copper needs wider tracks. Any other value, 'generic' included, uses the generic profile's minimum track width, and `summary` says so",
                        "default": "jlcpcb"
                    },
                    "limit": { "type": "integer", "minimum": 0, "description": "Maximum issues to list; the verdict and issues_count cover them all", "default": 50 },
                    "output": { "type": "string", "minLength": 1, "description": "Optional path to write the whole response JSON, every issue listed" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_validate_for_manufacturing(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "estimate_cost",
            "Estimate the total manufacturing cost for PCB fabrication and assembly at a given fab house. \
             Reads the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) and \
             reports provenance. \
             Counts the parts the board's BOM lists and returns an itemized rough estimate: \
             PCB, components, assembly, and total. For jlcpcb, parts with an LCSC field are priced \
             from the local JLCPCB catalog at the price break for the order's quantity, plus the \
             fee per unique Extended part; the response lists which parts were priced from the \
             catalog and which at an average.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "fab_house": {
                        "type": "string",
                        "description": "'jlcpcb' (default), 'pcbway', 'oshpark', in any case. Only 'jlcpcb' and 'pcbway' have price models of their own; 'oshpark' and any other value get generic bare-board prices, and `notes` says so",
                        "default": "jlcpcb"
                    },
                    "quantity": {
                        "type": "integer",
                        "description": "Number of boards to manufacture",
                        "default": 5
                    },
                    "layers": {
                        "type": "integer",
                        "description": "Copper layer count to quote at (2, 4, 6). Defaults to the count the board file declares; when given and different, the response reports both under board.copper_layers / board.board_copper_layers and warns."
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_estimate_cost(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::SavedSnapshot),
        #[cfg(feature = "jlcpcb")]
        tool!(
            "generate_jlcpcb_order_link",
            "Upload the board's Gerbers and drill files, and for assembly its BOM and CPL, to \
             JLCPCB through EasyEDA's order endpoint, and return a JLCPCB quote link that opens \
             with them loaded. This sends the design files to JLCPCB; it places no order and pays \
             nothing. DRC runs first on the exported board and any error refuses the upload \
             (skip_drc bypasses it). The files are export_manufacturing_package's for JLCPCB: \
             assembly needs the exact board open in KiCad with IPC enabled, and the saved schematic \
             for the BOM, whose LCSC, MPN and Manufacturer fields are sent; PCB-only orders read the \
             saved .kicad_pcb on disk (unsaved editor changes are excluded). Reports per-domain \
             provenance (`sources` and `source_evidence`).",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "schematic": { "type": "string", "description": "Path to the root .kicad_sch file, for the BOM. Required when include_assembly is true" },
                    "include_assembly": { "type": "boolean", "description": "Upload the BOM and CPL for JLCPCB SMT assembly with the Gerbers", "default": true },
                    "skip_drc": { "type": "boolean", "description": "Upload without running DRC first. Only when DRC's errors were reviewed and waived", "default": false },
                    "quantity": { "type": "integer", "minimum": 1, "maximum": 100000, "description": "Number of boards", "default": 5 },
                    "thickness": { "type": "number", "enum": [0.4, 0.6, 0.8, 1.0, 1.2, 1.6, 2.0], "description": "Board thickness in mm", "default": 1.6 },
                    "color": { "type": "string", "enum": ["Green", "Red", "Yellow", "Blue", "White", "Black", "Purple"], "description": "Solder mask colour", "default": "Green" },
                    "surface_finish": { "type": "string", "enum": ["HASL(with lead)", "LeadFree HASL", "ENIG"], "description": "Surface finish", "default": "HASL(with lead)" },
                    "copper_weight": { "type": "string", "enum": ["1", "2"], "description": "Outer copper weight in oz", "default": "1" },
                    "jlcpcb_cpl_corrections_path": {
                        "type": "string",
                        "description": "Optional path to a versioned JLCPCB CPL correction-policy JSON file, as export_manufacturing_package takes it"
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_generate_jlcpcb_order_link(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
    ];
    tools.extend(super::gerber::tools());
    tools
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_export_manufacturing_package(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    Ok(match build_package(args, ctx).await? {
        Ok(package) => package.into_result(),
        Err(refusal) => refusal,
    })
}

/// A package `build_package` wrote, and what an order link uploads from it
/// (#208): the board files, the BOM, the JLCPCB CPL and the live snapshot.
#[cfg_attr(not(feature = "jlcpcb"), allow(dead_code))]
pub(crate) struct PackageBuild {
    body: String,
    pub(crate) complete: bool,
    /// The Gerber and drill files written.
    pub(crate) board_files: Vec<PathBuf>,
    pub(crate) bom: Option<PathBuf>,
    pub(crate) cpl: Option<crate::fab::jlcpcb::JlcpcbCplExport>,
    pub(crate) snapshot: Option<crate::fab::jlcpcb::midpoints::Snapshot>,
    /// Keeps the staged copy alive.
    _staging: Option<tempfile::TempDir>,
}

impl PackageBuild {
    /// The package's response, as `export_manufacturing_package` gives it.
    #[cfg_attr(not(feature = "jlcpcb"), allow(dead_code))]
    pub(crate) fn body(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_default()
    }

    /// An incomplete package's body carries its `handler_error`.
    fn into_result(self) -> CallToolResult {
        CallToolResult {
            content: vec![crate::mcp::protocol::ToolContent::Text { text: self.body }],
            is_error: !self.complete,
        }
    }
}

/// The package's response, in the order a caller reads it: the verdict and
/// the warnings first, the placement evidence last (#69). `json!` sorts its
/// keys.
#[derive(serde::Serialize)]
struct PackageResponse<'a> {
    complete: bool,
    summary: &'a str,
    warnings: &'a [String],
    next_steps: &'a str,
    fab_house: &'a str,
    output_dir: &'a str,
    files: &'a [String],
    files_generated: &'a [serde_json::Value],
    gerber_layers: &'a [String],
    position_units: Option<&'a str>,
    position_side: Option<&'a str>,
    board_source: &'static str,
    project_settings_source: &'static str,
    sources: serde_json::Value,
    source_evidence: serde_json::Value,
    placement_orientation: Option<crate::fab::jlcpcb::JlcpcbOrientationSummary<'a>>,
    /// An incomplete package may have written some files, so it is a
    /// reportable failure rather than a refusal.
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<crate::mcp::error::ToolErrorKind>,
}

/// What an incomplete package's error says. Issue reports keep only a
/// fingerprint of it, so it names the steps that failed and nothing from the
/// design: each combination of steps gets a fingerprint of its own (#1571).
fn incomplete_package_message(failures: &[(&'static str, String)]) -> String {
    let steps = failures.iter().map(|(step, _)| *step).collect::<Vec<_>>();
    format!(
        "the package is incomplete (failed: {}): resolve its warnings and export again",
        steps.join(", ")
    )
}

/// The refusal for an input file that is not there (#1571). Any other failure
/// to look at it surfaces where the file is used.
fn missing_input(label: &str, path: &std::path::Path, remedy: &str) -> Option<CallToolResult> {
    matches!(path.try_exists(), Ok(false)).then(|| {
        CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::file_not_found(path),
            format!(
                "{label} file not found: {}. Nothing was exported; {remedy}.",
                path.display()
            ),
        )
    })
}

/// Writes the package `args` ask for: the body of `export_manufacturing_package`.
pub(crate) async fn build_package(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<Result<PackageBuild, CallToolResult>> {
    let board = get_path(args, "board")?;
    let output_dir = get_path(args, "output_dir")?;
    let fab_house = args["fab_house"].as_str().unwrap_or("jlcpcb");
    let include_assembly = args["include_assembly"].as_bool().unwrap_or(true);
    let profile = crate::fab::profile(fab_house);
    let assembly = profile.assembly;
    let schematic = args["schematic"].as_str().map(PathBuf::from);
    let requested_gerber_layers = match pcb_export::optional_string_array(args, "gerber_layers") {
        Ok(layers) => layers,
        Err(error) => return Ok(Err(error)),
    };
    let subtract_soldermask = args["subtract_soldermask"].as_bool().unwrap_or(false);
    let position_side = args["position_side"].as_str().unwrap_or("both");
    let position_units = args["position_units"].as_str().unwrap_or("mm");
    let jlcpcb_cpl_corrections_path = if args.get("jlcpcb_cpl_corrections_path").is_some() {
        Some(get_path(args, "jlcpcb_cpl_corrections_path")?)
    } else {
        None
    };
    let limit = match super::response_limit(args, 50) {
        Ok(limit) => limit,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if let Err((field, reason)) =
        pcb_export::validate_position_values("csv", position_side, position_units)
    {
        let public_field = match field {
            "side" => "position_side",
            "units" => "position_units",
            other => other,
        };
        return Ok(Err(invalid_arg(public_field, reason)));
    }
    if let Err((field, reason)) = assembly.check_arguments(
        include_assembly,
        position_units,
        jlcpcb_cpl_corrections_path.is_some(),
    ) {
        return Ok(Err(invalid_arg(field, reason)));
    }
    // Assembly needs the schematic; a fabrication-only package ignores it.
    let schematic = match (include_assembly, schematic) {
        (true, None) => {
            return Ok(Err(invalid_arg(
                "schematic",
                "assembly needs the schematic for its BOM; pass it, or include_assembly: false for a fabrication-only package. Nothing was exported",
            )));
        }
        (true, schematic) => schematic,
        (false, _) => None,
    };
    let inputs = [
        (
            "Schematic",
            schematic.as_deref(),
            "pass the path of the saved root .kicad_sch file, or include_assembly: false",
        ),
        (
            "CPL correction policy",
            jlcpcb_cpl_corrections_path.as_deref(),
            "pass the path of an existing policy file, or omit jlcpcb_cpl_corrections_path",
        ),
    ];
    for (label, path, remedy) in inputs {
        if let Some(refusal) = path.and_then(|path| missing_input(label, path, remedy)) {
            return Ok(Err(refusal));
        }
    }

    // Establish native geometry before creating/publishing any output. Keep the
    // staging owner alive for every CLI board export, not just CPL.
    let snapshot = match assembly.capture(ctx, &board, include_assembly).await? {
        Ok(super::BoardBinding::Bound(Some(snapshot))) => Some(snapshot),
        // Exported from the saved board, which must be there (#1571).
        Ok(super::BoardBinding::Bound(None)) => {
            if let Some(refusal) =
                missing_input("Board", &board, "pass the path of a saved .kicad_pcb file")
            {
                return Ok(Err(refusal));
            }
            None
        }
        Ok(super::BoardBinding::Unserved { absence, message }) => {
            return Ok(Err(midpoint_binding_refusal(absence, &message)));
        }
        Err(error) => return Ok(Err(midpoint_failure(error))),
    };
    if let Some(file) = existing_non_directory(&output_dir.join("gerbers")) {
        return Ok(Err(invalid_arg(
            "output_dir",
            format!(
                "'{}' is a file, not a folder, so the package cannot be written there; choose another output_dir or move that file. Nothing was exported",
                file.display()
            ),
        )));
    }
    let explicit_gerber_layers = !requested_gerber_layers.is_empty();
    let gerber_layers = if requested_gerber_layers.is_empty() {
        let board_source = match &snapshot {
            Some(snapshot) => snapshot.contents.clone(),
            None => tokio::fs::read_to_string(&board).await?,
        };
        pcb_export::standard_gerber_layers(&board_source)?
    } else {
        requested_gerber_layers
    };
    let project_file = board.with_extension("kicad_pro");
    let project_pro_present = project_file.try_exists()?;
    let snapshot_directory = if snapshot.is_some() {
        Some(tempfile::tempdir()?)
    } else {
        None
    };
    let export_board = if let (Some(snapshot), Some(directory)) = (&snapshot, &snapshot_directory) {
        let staged = directory
            .path()
            .join(board.file_name().context("board missing filename")?);
        tokio::fs::write(&staged, &snapshot.contents).await?;
        if project_pro_present {
            tokio::fs::copy(&project_file, staged.with_extension("kicad_pro")).await?;
        }
        staged
    } else {
        board.clone()
    };

    info!(target: "copperpour_core::tools::manufacturing",
        board = %board.display(),
        output_dir = %output_dir.display(),
        fab_house = %fab_house,
        include_assembly = include_assembly,
        "[BETA] Generating manufacturing package"
    );

    tokio::fs::create_dir_all(&output_dir).await?;

    let cli_path = &ctx.config.kicad_cli;
    let mut files_generated = Vec::new();
    let mut verified_paths = Vec::new();
    // Each step that left the package incomplete, with its warning.
    let mut failures: Vec<(&'static str, String)> = Vec::new();
    let mut cpl_designators = None;
    let mut bom_designators = None;
    let mut cpl_orientation_evidence = None;
    let mut orientation_evidence_path = None;
    let mut cpl_export = None;
    let mut bom_written = None;
    let mut gerbers_ok = false;
    let mut drill_ok = false;
    let mut positions_ok = false;

    // 1. Export Gerbers
    let gerber_dir = output_dir.join("gerbers");
    tokio::fs::create_dir_all(&gerber_dir).await?;
    let files_before = files_with_modified_time(&[&output_dir, &gerber_dir])?;
    let gerber_layer_refs = gerber_layers.iter().map(String::as_str).collect::<Vec<_>>();
    let mut board_files = Vec::new();
    match cli::export_gerber(
        cli_path,
        &export_board,
        &gerber_dir,
        &gerber_layer_refs,
        subtract_soldermask,
    )
    .await
    {
        Ok(gerber_files) => {
            gerbers_ok = true;
            board_files.extend(gerber_files.iter().cloned());
            info!(target: "copperpour_core::tools::manufacturing", files = gerber_files.len(), "[BETA] Gerber export succeeded");
            verified_paths.extend(gerber_files.iter().cloned());
            files_generated.push(json!({
                "type": "gerber",
                "path": gerber_dir.to_str().unwrap_or(""),
                "layers": gerber_layers.clone(),
                "subtract_soldermask": subtract_soldermask,
                "files": gerber_files.iter().map(|path| path.to_str().unwrap_or("")).collect::<Vec<_>>()
            }));
        }
        Err(e) => {
            error!(target: "copperpour_core::tools::manufacturing", error = %e, "[BETA] Gerber export failed");
            failures.push(("gerber_export", format!("Gerber export failed: {}", e)));
        }
    }

    // 2. Export drill files, into the gerber directory so a fab receives the
    //    plated and non-plated Excellon files alongside the layers they belong
    //    to. `--output` is a directory; the old `output_dir.join("drill.drl")`
    //    made KiCad create a directory named drill.drl, so the package
    //    advertised a "drill" file that was really an empty-looking folder and
    //    the real Excellon output never appeared in the file list at all.
    match cli::export_drill(cli_path, &export_board, &gerber_dir).await {
        Ok(drill_files) => {
            drill_ok = true;
            info!(target: "copperpour_core::tools::manufacturing", files = drill_files.len(), "[BETA] Drill export succeeded");
            board_files.extend(drill_files.iter().cloned());
            verified_paths.extend(drill_files.iter().cloned());
            for file in &drill_files {
                files_generated.push(json!({
                    "type": "drill",
                    "path": file.to_str().unwrap_or("")
                }));
            }
        }
        Err(e) => {
            error!(target: "copperpour_core::tools::manufacturing", error = %e, "[BETA] Drill export failed");
            failures.push(("drill_export", format!("Drill export failed: {e}")));
        }
    }

    // 3. Assembly files (BOM + pick-and-place)
    if include_assembly {
        // Pick-and-place (position file). KiCad's native CSV is retained for
        // generic callers. JLCPCB receives a structurally parsed CPL with the
        // exact vendor column contract instead of a header text replacement.
        let project_name = board
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("board");
        let pos_path = output_dir.join(assembly.positions_file_name(project_name));
        let position_result = assembly
            .export_positions(
                cli_path,
                &board,
                &export_board,
                &pos_path,
                position_side,
                position_units,
                jlcpcb_cpl_corrections_path.as_deref(),
                snapshot.as_ref(),
            )
            .await;
        match position_result {
            Ok(export) => {
                positions_ok = true;
                info!(target: "copperpour_core::tools::manufacturing", "[BETA] Position file export succeeded");
                if let Some(export) = export {
                    cpl_designators = Some(export.designators.clone());
                    cpl_orientation_evidence = Some(export.orientation_evidence.clone());
                    cpl_export = Some(export);
                }
                verified_paths.push(pos_path.clone());
                files_generated.push(json!({
                    "type": "pick_and_place",
                    "path": pos_path.to_str().unwrap_or(""),
                    "format": "csv",
                    "units": position_units,
                    "side": position_side
                }));
                // Every per-part list in full, beside the CPL it describes;
                // the response counts them (#69). It is not in `files`, as
                // nothing is uploaded with it.
                if let Some(evidence) = &cpl_orientation_evidence {
                    let path = pos_path.with_extension("orientation.json");
                    let written = async {
                        let text = serde_json::to_string_pretty(evidence)?;
                        cli::publish_verified_bytes(
                            &path,
                            text.as_bytes(),
                            "placement orientation evidence",
                        )
                        .await
                    }
                    .await;
                    match written {
                        Ok(()) => orientation_evidence_path = Some(path),
                        Err(e) => failures.push((
                            "orientation_evidence",
                            format!("Placement orientation evidence was not written: {e:#}"),
                        )),
                    }
                }
            }
            Err(e) => {
                error!(target: "copperpour_core::tools::manufacturing", error = %e, "[BETA] Position file export failed");
                failures.push((
                    "position_export",
                    format!("Position file export failed: {e:#}"),
                ));
            }
        }

        // BOM
        if let Some(ref sch) = schematic {
            let bom_path = output_dir.join(assembly.bom_file_name(project_name));
            // Without bom_fields the package gets kicad-cli's fixed
            // Reference,Value,Footprint,QUANTITY,DNP set — no MPN, no supplier
            // part number, nothing a fab can source a part from.
            let bom_options = cli::BomOptions {
                fields: args["bom_fields"].as_str(),
                labels: args["bom_labels"].as_str(),
                group_by: args["bom_group_by"].as_str(),
                exclude_dnp: assembly.bom_excludes_dnp(),
            };
            let bom_result = assembly
                .export_bom(cli_path, sch, &bom_path, &bom_options)
                .await;
            match bom_result {
                Ok(()) => {
                    // Parts fitted by hand leave the assembler's BOM as they
                    // already leave its CPL, for a list of their own (#681).
                    let hand_fitted = match &snapshot {
                        Some(snapshot) => {
                            let path =
                                output_dir.join(format!("BOM-hand-fitted-{project_name}.csv"));
                            split_hand_fitted_bom(
                                &bom_path,
                                &path,
                                &snapshot.hand_fitted,
                                bom_options.fields,
                            )
                            .await
                            .map(|designators| designators.map(|designators| (path, designators)))
                        }
                        None => Ok(None),
                    };
                    match hand_fitted {
                        Ok(Some((path, designators))) => files_generated.push(json!({
                            "type": "bom_hand_fitted",
                            "path": path.to_str().unwrap_or(""),
                            "format": "csv",
                            "designators": designators,
                            "note": "Parts fitted by hand: kept out of the assembler's BOM and CPL by their footprint's exclude_from_pos_files attribute, listed here for purchase. Not for upload."
                        })),
                        Ok(None) => {}
                        Err(e) => {
                            error!(target: "copperpour_core::tools::manufacturing", error = %e, "[BETA] Hand-fitted BOM split failed");
                            failures.push(("hand_fitted_bom", format!("Hand-fitted BOM split failed: {e:#}")));
                        }
                    }
                    let parsed = assembly
                        .bom_designators(&bom_path, cpl_designators.as_ref())
                        .await?;
                    match parsed {
                        Ok(designators) => {
                            info!(target: "copperpour_core::tools::manufacturing", "[BETA] BOM export succeeded");
                            bom_designators = designators;
                            bom_written = Some(bom_path.clone());
                            verified_paths.push(bom_path.clone());
                            files_generated.push(json!({
                                "type": "bom",
                                "path": bom_path.to_str().unwrap_or(""),
                                "format": "csv",
                                "fields": bom_options.fields
                            }));
                        }
                        Err(e) => {
                            error!(target: "copperpour_core::tools::manufacturing", error = %e, "[BETA] JLCPCB BOM validation failed");
                            failures.push((
                                "bom_validation",
                                format!("JLCPCB BOM validation failed: {e:#}"),
                            ));
                        }
                    }
                }
                Err(e) => {
                    error!(target: "copperpour_core::tools::manufacturing", error = %e, "[BETA] BOM export failed");
                    failures.push(("bom_export", format!("BOM export failed: {}", e)));
                }
            }
        }

        if let (Some(cpl), Some(bom)) = (&cpl_designators, &bom_designators)
            && let Some(mismatch) = assembly.designator_mismatch(cpl, bom)
        {
            failures.push(("bom_cpl_mismatch", mismatch));
        }
    }

    // Derive the public file list only from artifacts the CLI boundary already
    // verified as regular and non-empty. A stale or empty directory entry can
    // no longer make an incomplete package look successful (#252).
    let relative = |path: &PathBuf| {
        path.strip_prefix(&output_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let mut all_files = verified_paths.iter().map(relative).collect::<Vec<_>>();
    all_files.sort();
    all_files.dedup();

    // Placement warnings do not make the files incomplete, but they must never
    // be summarized as "No warnings": each names parts left at KiCad's raw
    // rotation that the JLCPCB preview still has to confirm.
    let complete = failures.is_empty();
    let incomplete = (!complete).then(|| incomplete_package_message(&failures));
    let mut warnings = failures
        .into_iter()
        .map(|(_, warning)| warning)
        .collect::<Vec<_>>();
    let placement_warnings = cpl_orientation_evidence
        .as_ref()
        .map(crate::fab::jlcpcb::JlcpcbOrientationEvidence::review_warnings)
        .unwrap_or_default();
    let placement_warning_count = placement_warnings.len();
    warnings.extend(placement_warnings);

    // A new modification time shows that this run replaced a file, also one
    // `files` leaves out or a failed step wrote. Two quick exports can give a
    // file the same time twice, so a file in `files` never counts (#2052).
    let not_written = files_before
        .iter()
        .filter(|(path, modified)| {
            !verified_paths.contains(path) && file_modified_time(path) == Some(*modified)
        })
        .map(|(path, _)| relative(path))
        .collect::<Vec<_>>();
    if !not_written.is_empty() {
        warnings.push(format!(
            "Files already in output_dir that this run did not write ({}): {}. They were left in place; do not upload them with this package.",
            not_written.len(),
            crate::tools::join_bounded(&not_written, MAX_LISTED_OLD_FILES, String::clone)
        ));
    }

    let mut summary = format!(
        "{} for {}. {} verified non-empty files. {}",
        if complete {
            "Complete package"
        } else {
            "INCOMPLETE package"
        },
        fab_house.to_uppercase(),
        all_files.len(),
        if warnings.is_empty() {
            "No warnings.".to_string()
        } else if placement_warning_count > 0 {
            format!(
                "{} warnings, {placement_warning_count} of them placement orientations to check in JLCPCB Component Placements.",
                warnings.len()
            )
        } else {
            format!("{} warnings.", warnings.len())
        }
    );
    if let Some(note) = profile.generic_note(fab_house) {
        summary.push_str(&format!(" {note}."));
    }

    info!(target: "copperpour_core::tools::manufacturing",
        complete = complete,
        files = all_files.len(),
        warnings = warnings.len(),
        "[BETA] Manufacturing package finished"
    );

    let next_steps = if complete {
        let upload = format!(
            "Upload only the verified paths listed in `files` from {} to {}'s order page. Gerbers go in the PCB order; BOM and CPL/positions go in the assembly order.",
            output_dir.display(),
            fab_house.to_uppercase()
        );
        match assembly.after_upload().filter(|_| include_assembly) {
            Some(then) => format!("{upload} {then}"),
            None => upload,
        }
    } else {
        "Do not upload this package. Resolve every warning and export again.".to_string()
    };
    let board_domain_source = if snapshot.is_some() {
        super::board_source::FROM_IPC
    } else {
        super::board_source::FROM_SAVED_BOARD
    };
    let mut sources = json!({
        "board": board_domain_source,
        "project_settings": if project_pro_present {
            super::board_source::FROM_PROJECT_FILE
        } else {
            super::board_source::FROM_UNAVAILABLE
        },
        "gerber_layers": if explicit_gerber_layers {
            super::board_source::FROM_ARGUMENT
        } else {
            board_domain_source
        },
        "gerbers": if gerbers_ok {
            super::board_source::FROM_KICAD_CLI
        } else {
            super::board_source::FROM_UNAVAILABLE
        },
        "drill": if drill_ok {
            super::board_source::FROM_KICAD_CLI
        } else {
            super::board_source::FROM_UNAVAILABLE
        },
    });
    if include_assembly {
        sources["positions"] = json!(if positions_ok {
            if snapshot.is_some() {
                super::board_source::FROM_DERIVED
            } else {
                super::board_source::FROM_KICAD_CLI
            }
        } else {
            super::board_source::FROM_UNAVAILABLE
        });
        sources["schematic"] = json!(super::board_source::FROM_SAVED_SCHEMATIC);
        sources["bom"] = json!(if bom_written.is_some() {
            super::board_source::FROM_KICAD_CLI
        } else {
            super::board_source::FROM_UNAVAILABLE
        });
    }
    let board_evidence = if snapshot.is_some() {
        super::board_source::live_evidence()
    } else {
        super::board_source::saved_snapshot_evidence(ctx, &board)
    };
    let source_evidence =
        super::board_source::with_saved_schematic_evidence(board_evidence, schematic.as_deref());
    let evidence_path = orientation_evidence_path
        .as_deref()
        .and_then(std::path::Path::to_str);
    let body = serde_json::to_string(&PackageResponse {
        complete,
        summary: &summary,
        warnings: &warnings,
        next_steps: &next_steps,
        fab_house,
        output_dir: output_dir.to_str().unwrap_or(""),
        files: &all_files,
        files_generated: &files_generated,
        gerber_layers: &gerber_layers,
        position_units: include_assembly.then_some(position_units),
        position_side: include_assembly.then_some(position_side),
        board_source: if snapshot.is_some() {
            "stable_live_ipc_snapshot"
        } else {
            "saved_file"
        },
        project_settings_source: "saved_kicad_pro_if_present",
        sources,
        source_evidence,
        placement_orientation: cpl_orientation_evidence
            .as_ref()
            .map(|evidence| evidence.summary(evidence_path, limit)),
        message: incomplete.as_deref(),
        error: incomplete
            .clone()
            .map(|reason| crate::mcp::error::ToolErrorKind::HandlerError { reason }),
    })
    .unwrap();
    Ok(Ok(PackageBuild {
        body,
        complete,
        board_files,
        bom: bom_written,
        cpl: cpl_export,
        snapshot,
        _staging: snapshot_directory,
    }))
}

/// Moves the `hand_fitted` parts out of the JLCPCB BOM at `bom` into
/// `hand_bom` (#681): the hand-fitted list is written first, then the BOM is
/// replaced by the assembler's rows. The parts moved, or `None` when the BOM
/// lists none of them: the BOM is left as it is, and a `hand_bom` file left by
/// an earlier export is removed, so the folder holds no stale list.
async fn split_hand_fitted_bom(
    bom: &std::path::Path,
    hand_bom: &std::path::Path,
    hand_fitted: &std::collections::BTreeSet<String>,
    fields: Option<&str>,
) -> anyhow::Result<Option<std::collections::BTreeSet<String>>> {
    let split = if hand_fitted.is_empty() {
        None
    } else {
        let source = tokio::fs::read_to_string(bom).await?;
        crate::fab::jlcpcb::split_hand_fitted_bom(&source, hand_fitted, fields)?
    };
    let Some(split) = split else {
        remove_stale_hand_fitted_bom(hand_bom).await?;
        return Ok(None);
    };
    cli::publish_verified_bytes(hand_bom, split.hand_fitted.as_bytes(), "hand-fitted BOM").await?;
    cli::publish_verified_bytes(bom, split.assembly.as_bytes(), "JLCPCB BOM").await?;
    Ok(Some(split.designators))
}

/// Files named in the warning about files this run did not write.
const MAX_LISTED_OLD_FILES: usize = 20;

/// The files directly in `dirs`, by path, with their modification times.
fn files_with_modified_time(
    dirs: &[&std::path::Path],
) -> anyhow::Result<Vec<(PathBuf, std::time::SystemTime)>> {
    let mut files = Vec::new();
    for dir in dirs {
        for entry in std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let path = entry?.path();
            if let Some(modified) = file_modified_time(&path) {
                files.push((path, modified));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// When the file at `path` was last modified; `None` when no file is there.
fn file_modified_time(path: &std::path::Path) -> Option<std::time::SystemTime> {
    let meta = std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    meta.modified().ok()
}

/// The deepest existing entry at or above `dir` when it is not a directory:
/// the file that keeps `dir` from being created.
fn existing_non_directory(dir: &std::path::Path) -> Option<&std::path::Path> {
    dir.ancestors()
        .find_map(|path| {
            std::fs::metadata(path)
                .ok()
                .map(|meta| (path, meta.is_dir()))
        })
        .and_then(|(path, is_dir)| (!is_dir).then_some(path))
}

/// Removes the hand-fitted list an earlier export wrote at `hand_bom`, if
/// there is one. Only a file is removed; anything else at that path is left.
/// A name too long for the file system cannot have been written, so it has
/// nothing to remove either.
async fn remove_stale_hand_fitted_bom(hand_bom: &std::path::Path) -> anyhow::Result<()> {
    match tokio::fs::symlink_metadata(hand_bom).await {
        Ok(meta) if meta.is_file() => tokio::fs::remove_file(hand_bom)
            .await
            .with_context(|| format!("removing stale {}", hand_bom.display())),
        Ok(_) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidFilename
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// The order did not reach upload. Local export and staging may have run.
#[cfg(feature = "jlcpcb")]
fn order_not_uploaded(reason: impl Into<String>, detail: serde_json::Value) -> CallToolResult {
    let reason = reason.into();
    let mut body = json!({ "uploaded": false, "upload_outcome": "not_sent", "reason": reason });
    if let serde_json::Value::Object(extra) = detail {
        body.as_object_mut().unwrap().extend(extra);
    }
    crate::outcome::extend(
        CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::PlanBlocked {
                operation: "generate_jlcpcb_order_link".into(),
                reasons: vec![reason.clone()],
            },
            reason,
        ),
        body,
    )
}

/// The endpoint received the files, or may have, and gave no usable link:
/// EasyEDA may hold them under `order_id`.
#[cfg(feature = "jlcpcb")]
fn order_outcome_uncertain(
    base: &str,
    order_id: &str,
    reason: String,
    body: serde_json::Value,
) -> CallToolResult {
    crate::outcome::extend(
        CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
                operation: "generate_jlcpcb_order_link".into(),
                path: crate::fab::jlcpcb::order::save_url(base, order_id),
                reason: reason.clone(),
            },
            reason,
        ),
        body,
    )
}

#[cfg(feature = "jlcpcb")]
fn order_upload_failed(
    base: &str,
    order_id: &str,
    failure: crate::fab::jlcpcb::order::UploadFailure,
) -> CallToolResult {
    use crate::fab::jlcpcb::order::UploadOutcome;
    crate::mcp::handler::ToolFailureCapture::ReportAs(failure.class).apply_to_current_call();
    let reason = failure.to_string();
    let body = json!({
        "uploaded": failure.uploaded(),
        "upload_outcome": failure.outcome,
        "http_status": failure.http_status,
        "order_url": null,
        "order_id": order_id,
        "reason": reason,
        "recovery": failure.recovery(),
    });
    match failure.outcome {
        UploadOutcome::NotSent => crate::outcome::extend(
            CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                reason,
            ),
            body,
        ),
        UploadOutcome::Sent | UploadOutcome::Uncertain => {
            order_outcome_uncertain(base, order_id, reason, body)
        }
    }
}

/// Writes the package as `export_manufacturing_package` does, runs DRC on the
/// board it was exported from, and uploads it as EasyEDA Pro's "Order PCB"
/// does (#208). Every check runs before the one network request.
#[cfg(feature = "jlcpcb")]
async fn handle_generate_jlcpcb_order_link(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    use crate::fab::jlcpcb::order;
    let board = get_path(args, "board")?;
    let include_assembly = args["include_assembly"].as_bool().unwrap_or(true);
    let skip_drc = args["skip_drc"].as_bool().unwrap_or(false);
    let staging = tempfile::tempdir()?;
    let mut package_args = json!({
        "board": board,
        "output_dir": staging.path().join("package"),
        "fab_house": "jlcpcb",
        "include_assembly": include_assembly,
        "bom_fields": order::BOM_FIELDS,
        "bom_labels": order::BOM_LABELS,
        "bom_group_by": order::BOM_GROUP_BY,
    });
    for input in ["schematic", "jlcpcb_cpl_corrections_path"] {
        if let Some(path) = args.get(input) {
            package_args[input] = path.clone();
        }
    }
    let package = match build_package(&package_args, ctx).await? {
        Ok(package) => package,
        Err(refusal) => return Ok(refusal),
    };
    upload_order_package(args, ctx, &board, include_assembly, skip_drc, package).await
}

/// Shared preflight/upload path, also exercised with prepared packages in
/// refusal tests so an unrelated export failure cannot mask a missing guard.
#[cfg(feature = "jlcpcb")]
async fn upload_order_package(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board: &std::path::Path,
    include_assembly: bool,
    skip_drc: bool,
    package: PackageBuild,
) -> anyhow::Result<CallToolResult> {
    use crate::fab::jlcpcb::order;
    let package_body = package.body();
    if !package.complete {
        return Ok(order_not_uploaded(
            "the package is incomplete: resolve its warnings and retry",
            json!({ "warnings": package_body["warnings"] }),
        ));
    }

    let board_source = match &package.snapshot {
        Some(snapshot) => snapshot.contents.clone(),
        None => tokio::fs::read_to_string(board).await?,
    };
    let drc = if skip_drc {
        json!({ "skipped": true })
    } else {
        let drc_staging = tempfile::tempdir()?;
        let drc_board = stage_board_for_drc(board, &board_source, drc_staging.path()).await?;
        let report = match cli::run_drc(&ctx.config.kicad_cli, &drc_board, false).await {
            Ok(report) => report,
            Err(error) => {
                return Ok(order_not_uploaded(
                    format!(
                        "DRC could not run: {error:#}. Fix the kicad-cli path, or pass skip_drc: true after checking the board yourself"
                    ),
                    json!({}),
                ));
            }
        };
        if let Some(refusal) = drc_refusal(&report) {
            return Ok(refusal);
        }
        json!({
            "errors": 0,
            "warnings": report.all().filter(|violation| violation.severity == "warning").count(),
            "unconnected_items": report.unconnected_items.as_ref().map(Vec::len),
            "board": "the board the files were exported from",
            "schematic_parity": "not checked: validate_for_manufacturing compares the board with its schematic",
        })
    };

    let tree = copperpour_sexp::parser::parse_sexp(&board_source)?;
    let layers = copperpour_sexp::layers::copper_layer_count(&tree);
    let Some((width_mm, length_mm)) =
        board_outline_size(&tree).filter(|(w, l)| *w > 0.0 && *l > 0.0)
    else {
        return Ok(order_not_uploaded(
            "the board has no Edge.Cuts outline to measure, and the quote needs its size",
            json!({}),
        ));
    };

    let gerber_zip = order::zip_files(&package.board_files)?;
    let assembly = if include_assembly {
        let cpl = package
            .cpl
            .as_ref()
            .context("the package has no JLCPCB CPL")?;
        let snapshot = package
            .snapshot
            .as_ref()
            .context("the package has no live snapshot")?;
        let bom = package.bom.as_ref().context("the package has no BOM")?;
        let bom_lines = order::bom_lines(&tokio::fs::read_to_string(bom).await?)?;
        let cpl_lines = order::cpl_lines(&cpl.bytes, &cpl.kicad_positions, &snapshot.midpoints)?;
        Some((
            order::utf16le_with_bom(&order::easyeda_bom(&bom_lines)),
            order::utf16le_with_bom(&order::easyeda_cpl(&cpl_lines)),
        ))
    } else {
        None
    };
    let project = board
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("board");
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let options = order::OrderOptions {
        gerber_name: format!("{project}_{seconds}.zip"),
        layers,
        width_mm,
        length_mm,
        quantity: args["quantity"].as_u64().unwrap_or(5),
        thickness_mm: args["thickness"].as_f64().unwrap_or(1.6),
        color: args["color"].as_str().unwrap_or("Green").to_owned(),
        surface_finish: args["surface_finish"]
            .as_str()
            .unwrap_or("HASL(with lead)")
            .to_owned(),
        copper_weight: args["copper_weight"].as_str().unwrap_or("1").to_owned(),
    };
    let files = order::OrderFiles {
        gerber_zip,
        assembly,
    };
    let order_id = uuid::Uuid::new_v4().simple().to_string();
    let boundary = format!("----CopperpourOrder{}", uuid::Uuid::new_v4().simple());
    let body = order::multipart_body(&files, &options, &boundary);
    let base = order::order_base(args);
    #[cfg(any(test, feature = "test-support"))]
    let loopback = crate::order_test_support::ORDER_ENDPOINT
        .try_with(Clone::clone)
        .ok();
    #[cfg(any(test, feature = "test-support"))]
    let base = loopback.as_deref().unwrap_or(base);
    info!(target: "copperpour_core::tools::manufacturing", board = %board.display(), order_id = %order_id, "Uploading the JLCPCB order");
    let answer = match order::upload(base, &order_id, &boundary, body).await {
        Ok(answer) => answer,
        Err(error) => return Ok(order_upload_failed(base, &order_id, error)),
    };
    // The files were sent; a link may still be missing from the answer.
    let link = match order::order_link(&answer) {
        Ok(link) => link,
        Err(error) => {
            crate::mcp::handler::ToolFailureCapture::ReportAs(
                "the order endpoint's answer has no usable link",
            )
            .apply_to_current_call();
            let reason = format!("{error:#}");
            return Ok(order_outcome_uncertain(
                base,
                &order_id,
                reason.clone(),
                json!({
                    "uploaded": true,
                    "upload_outcome": "sent",
                    "order_url": null,
                    "reason": reason,
                    "order_id": order_id,
                    "recovery": order::SENT_RECOVERY,
                }),
            ));
        }
    };
    let mut order_sources = json!({
        "board": if package.snapshot.is_some() {
            super::board_source::FROM_IPC
        } else {
            super::board_source::FROM_SAVED_BOARD
        },
        "drc": if skip_drc {
            super::board_source::FROM_UNAVAILABLE
        } else {
            super::board_source::FROM_KICAD_CLI
        },
    });
    // The other domains are what the package observed, not a fresh look at disk.
    for domain in [
        "project_settings",
        "gerbers",
        "drill",
        "schematic",
        "bom",
        "positions",
    ] {
        if let Some(source) = package_body["sources"].get(domain) {
            order_sources[domain] = source.clone();
        }
    }
    let mut source_evidence = if package.snapshot.is_some() {
        super::board_source::live_evidence()
    } else {
        super::board_source::saved_snapshot_evidence(ctx, board)
    };
    if include_assembly
        && let Some(schematic_evidence) = package_body["source_evidence"].get("schematic")
    {
        source_evidence["schematic"] = schematic_evidence.clone();
    }
    let mut response = json!({
        "uploaded": true,
        "upload_outcome": "sent",
        "order_url": link.url,
        "upload_id": link.id,
        "order_id": order_id,
        "sent_to": order::save_url(base, &order_id),
        "sent": {
            "gerber_files": package.board_files.len(),
            "bom": include_assembly,
            "cpl": include_assembly,
        },
        "board": { "width_mm": width_mm, "length_mm": length_mm, "copper_layers": layers },
        "order": {
            "quantity": options.quantity,
            "thickness_mm": options.thickness_mm,
            "color": options.color,
            "surface_finish": options.surface_finish,
            "copper_weight_oz": options.copper_weight,
        },
        "drc": drc,
        "board_source": package_body["board_source"],
        "placement_orientation": without_evidence_path(&package_body["placement_orientation"]),
        "next_steps": "Open order_url and sign in to JLCPCB. Check the board in JLCPCB's viewer and its size, layers and options; with assembly, check every part in the PCBA step's Component Placements before ordering. Nothing has been ordered or paid.",
    });
    super::board_source::provenance(&mut response, order_sources, source_evidence);
    Ok(CallToolResult::json(&response))
}

/// The package's placement summary without its `evidence_path`: the order
/// link's package is written to a temporary directory, gone once it answers.
#[cfg(feature = "jlcpcb")]
fn without_evidence_path(orientation: &serde_json::Value) -> serde_json::Value {
    let mut orientation = orientation.clone();
    if let Some(fields) = orientation.as_object_mut() {
        fields.remove("evidence_path");
    }
    orientation
}

/// A copy of the exported board, with the project's settings and custom
/// rules beside it, for DRC to check what is uploaded without writing a
/// report into the project.
#[cfg(feature = "jlcpcb")]
async fn stage_board_for_drc(
    board: &std::path::Path,
    contents: &str,
    staging: &std::path::Path,
) -> anyhow::Result<PathBuf> {
    let dir = staging.join("drc");
    tokio::fs::create_dir_all(&dir).await?;
    let staged = dir.join(board.file_name().context("the board path names no file")?);
    tokio::fs::write(&staged, contents).await?;
    for extension in ["kicad_pro", "kicad_dru"] {
        let beside = board.with_extension(extension);
        if beside.try_exists()? {
            tokio::fs::copy(&beside, staged.with_extension(extension)).await?;
        }
    }
    Ok(staged)
}

/// The refusal DRC's report gives an upload: any error, or a report that
/// leaves out the unconnected items, which are what an unrouted board shows.
#[cfg(feature = "jlcpcb")]
fn drc_refusal(report: &cli::DrcReport) -> Option<CallToolResult> {
    if report.unconnected_items.is_none() {
        return Some(order_not_uploaded(
            "kicad-cli did not report DRC's unconnected items, so an unrouted board can't be told from a routed one; update kicad-cli, or pass skip_drc: true",
            json!({}),
        ));
    }
    let errors: Vec<_> = report
        .all()
        .filter(|violation| violation.severity == "error")
        .collect();
    if errors.is_empty() {
        return None;
    }
    let shown: Vec<_> = errors
        .iter()
        .take(25)
        .map(|violation| {
            json!({
                "rule": violation.rule,
                "description": violation.description,
                "pos": violation.pos,
            })
        })
        .collect();
    Some(order_not_uploaded(
        format!(
            "DRC reports {} error(s) on the exported board. Fix them, or pass skip_drc: true once they are reviewed and waived",
            errors.len()
        ),
        json!({ "drc_errors": shown, "drc_error_count": errors.len() }),
    ))
}

fn midpoint_binding_refusal(absence: super::BoardEditorAbsence, reason: &str) -> CallToolResult {
    let mut recovery = super::ipc_recovery::for_board_editor_absence(absence, reason);
    recovery.troubleshooting_url = Some(super::ipc_recovery::troubleshooting_url(
        "jlcpcb-assembly-cannot-obtain-native-midpoint-geometry",
    ));
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::EditorUnavailable {
            editor: "pcbnew".into(),
            reason: reason.into(),
        },
        format!(
            "KiCad {} ({reason}). JLCPCB assembly needs native midpoint geometry from the exact board open in KiCad with IPC enabled. No package was exported or uploaded. For fabrication only, set include_assembly to false.",
            absence.observed()
        ),
        recovery,
    )
}

fn midpoint_failure(error: copperpour_ipc::IpcFailure) -> CallToolResult {
    use crate::mcp::error::ToolErrorKind;
    use copperpour_ipc::IpcFailure;
    let message = format!(
        "JLCPCB assembly requires native midpoint geometry from the exact board open in KiCad with IPC enabled; no package was exported. {error}"
    );
    match error {
        IpcFailure::Target { error, .. } => crate::tools::ipc_target_error_result(&error),
        IpcFailure::Unreachable {
            reason,
            message: raw_message,
            candidates,
        } => CallToolResult::error_kind_with_recovery(
            ToolErrorKind::EditorUnavailable {
                editor: "pcbnew".into(),
                reason: raw_message.clone(),
            },
            message,
            crate::tools::ipc_recovery::for_unreachable(reason, None, &candidates, &raw_message),
        ),
        // This path only reads; an unanswered read does not imply a mutation.
        other => CallToolResult::error_kind_with_recovery(
            ToolErrorKind::HandlerError {
                reason: format!("native_midpoint_unavailable: {other}"),
            },
            message,
            crate::tools::ipc_recovery::for_ipc_failure(&other),
        ),
    }
}

async fn handle_validate_for_manufacturing(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let fab_house = args["fab_house"].as_str().unwrap_or("jlcpcb");
    let limit = match super::response_limit(args, 50) {
        Ok(limit) => limit,
        Err(refusal) => return Ok(refusal),
    };
    let output = args["output"].as_str();
    // Refused before the board is read, as `run_drc` refuses its report path.
    if let Some(output) = output
        && !super::drc::report_destination_is_safe(std::path::Path::new(output), &board).map_err(
            |error| anyhow::anyhow!("could not resolve report destination {output}: {error}"),
        )?
    {
        return Ok(invalid_arg(
            "output",
            "destination overlaps the board or its project or custom-rules file, is a \
                 schematic file or a directory, has a non-directory ancestor, or cannot be \
                 resolved safely",
        ));
    }

    info!(target: "copperpour_core::tools::manufacturing",
        board = %board.display(),
        fab_house = %fab_house,
        "[BETA] Running manufacturing validation"
    );

    let content = tokio::fs::read_to_string(&board).await?;
    let tree = copperpour_sexp::parser::parse_sexp(&content)?;

    let mut issues = Vec::new();

    // Check board outline
    let has_outline = content.contains("Edge.Cuts");
    if !has_outline {
        issues.push(json!({
            "severity": "error",
            "issue": "No board outline found on Edge.Cuts layer",
            "fix": "Add a board outline using add_board_outline before ordering"
        }));
    }

    // Check that footprints exist
    let fp_count = tree.find_all("footprint").len();
    if fp_count == 0 {
        issues.push(json!({
            "severity": "error",
            "issue": "No footprints found on the board",
            "fix": "Open the PCB in KiCAD and run Tools > Update PCB from Schematic (kicad-cli has no 'pcb sync' command)"
        }));
    }

    // Check layer count — structurally, from the `(layers …)` table, through
    // the same function `get_board_info` uses (#461). Counting the substring
    // `signal)` missed every `power`/`mixed`/`jumper` copper layer.
    let copper_layers = copperpour_sexp::layers::copper_layer_count(&tree);
    debug!(target: "copperpour_core::tools::manufacturing",
        copper_layers = copper_layers,
        "[BETA] Detected copper layers"
    );

    // Fab-specific checks
    let profile = crate::fab::profile(fab_house);
    let min_trace = profile.min_trace_mm(copper_layers);
    let generic_note = profile.generic_note(fab_house);
    let minimum_owner = if generic_note.is_some() {
        "the generic profile"
    } else {
        fab_house
    };

    // The minimum track width rule, which KiCad keeps in the project file
    let project_settings = match super::verification::project_min_track_width(&board) {
        Ok(min_tw) => {
            if min_tw < min_trace {
                issues.push(json!({
                    "severity": "error",
                    "issue": format!("Configured minimum track width {min_tw}mm is below {minimum_owner}'s minimum ({min_trace:.3}mm)"),
                    "fix": format!("Increase the minimum track width to {min_trace:.3}mm in Board Setup > Design Rules > Constraints")
                }));
            }
            super::board_source::FROM_PROJECT_FILE
        }
        Err(reason) => {
            issues.push(json!({
                "severity": "warning",
                "issue": format!("The configured minimum track width was not compared with {minimum_owner}'s minimum ({min_trace:.3}mm): {reason}"),
                "fix": "Save the project with a minimum track width (Board Setup > Design Rules > \
                        Constraints) beside the board, then re-run"
            }));
            super::board_source::FROM_UNAVAILABLE
        }
    };

    // Check for unrouted nets (ratsnest)
    let (net_count, track_count) = count_nets_and_tracks(&tree);
    if net_count > 3 && track_count == 0 {
        issues.push(json!({
            "severity": "error",
            "issue": format!("{} nets defined but no traces routed", net_count),
            "fix": "Route traces using route_trace before manufacturing"
        }));
    }

    // That heuristic only fires on a board with *zero* tracks, so a board
    // routed except for one net sailed past it — and nothing here had ever
    // consulted DRC, which is the only thing that actually knows. This tool
    // returned READY on a board with 25 DRC errors and an unrouted item
    // (#247). A readiness verdict now requires the evidence.
    let drc = cli::run_drc(&ctx.config.kicad_cli, &board, false).await;
    // One issue per DRC error, listed after every other issue: a long DRC
    // report must not push the board's own findings, or a check that did not
    // run, out of the bounded list (#69).
    let mut drc_errors = Vec::new();
    let drc_summary = match &drc {
        Ok(report) => {
            for violation in report.all().filter(|v| v.severity == "error") {
                drc_errors.push(json!({
                    "severity": "error",
                    "issue": format!("DRC [{}]: {}", violation.rule, violation.description),
                    "fix": "Fix in the PCB editor, or waive the rule deliberately; \
                            run_drc lists every violation with its location"
                }));
            }
            for missing in report.missing_categories() {
                // Two different fixes hide behind a null parity count: an
                // older kicad-cli, or no schematic beside the board (#516).
                let (issue, fix) = match (missing, &report.schematic_parity_diagnostic) {
                    ("schematic_parity", Some(reason)) => (
                        format!("DRC schematic parity was not checked: {reason}"),
                        "Readiness cannot be established without it; save the project's \
                         schematic beside the board (same file stem) so kicad-cli can \
                         compare them, then re-run",
                    ),
                    _ => (
                        format!("kicad-cli did not report DRC '{missing}'"),
                        "Readiness cannot be established without it; check the \
                         kicad-cli version",
                    ),
                };
                issues.push(json!({
                    "severity": "error",
                    "issue": issue,
                    "fix": fix
                }));
            }
            super::drc::readiness_summary(report)
        }
        Err(error) => {
            issues.push(json!({
                "severity": "error",
                "issue": format!("DRC could not run: {error:#}"),
                "fix": "Without DRC this tool cannot tell a clean board from a \
                        broken one; fix the kicad-cli path and re-run"
            }));
            serde_json::Value::Null
        }
    };
    issues.extend(drc_errors);

    let verdict = if issues.iter().any(|i| i["severity"] == "error") {
        "NOT READY"
    } else if !issues.is_empty() {
        "NEEDS REVIEW"
    } else {
        "READY"
    };

    info!(target: "copperpour_core::tools::manufacturing",
        verdict = verdict,
        issues = issues.len(),
        "[BETA] Manufacturing validation complete"
    );

    let mut summary = format!(
        "{}: {} issues found. {} footprints, {} copper layers.",
        verdict,
        issues.len(),
        fp_count,
        copper_layers
    );
    if let Some(note) = generic_note {
        summary.push_str(&format!(" {note}."));
    }
    let board_info = json!({
        "footprint_count": fp_count,
        "copper_layers": copper_layers,
        "net_count": net_count,
        "track_count": track_count
    });
    let sources = json!({
        "board": super::board_source::FROM_SAVED_BOARD,
        "project_settings": project_settings,
        "drc": if drc.is_ok() {
            super::board_source::FROM_KICAD_CLI
        } else {
            super::board_source::FROM_UNAVAILABLE
        },
    });
    let source_evidence = super::board_source::saved_snapshot_evidence(ctx, &board);
    let response = |limit| {
        let listed = super::BoundedList::new(&issues, limit);
        ValidationResponse {
            verdict,
            summary: &summary,
            fab_house,
            board_info: &board_info,
            drc: &drc_summary,
            sources: &sources,
            source_evidence: &source_evidence,
            issues_count: listed.count,
            issues_shown: listed.shown,
            issues_truncated: listed.truncated,
            issues: listed.items,
        }
    };
    if let Some(output) = output {
        let written = async {
            let text = serde_json::to_string_pretty(&response(usize::MAX))?;
            super::drc::write_report(output, &text).await
        }
        .await;
        if let Err(error) = written {
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::HandlerError {
                    reason: format!("the full response was not written to {output}: {error:#}"),
                },
                "Nothing was changed. Choose a writable output path and run the check again.",
            ));
        }
    }
    Ok(CallToolResult::text(
        serde_json::to_string(&response(limit)).unwrap(),
    ))
}

/// `validate_for_manufacturing`'s response, the verdict first and the issues
/// last (#69): `json!` sorts its keys, which put `verdict` after every issue.
#[derive(serde::Serialize)]
struct ValidationResponse<'a> {
    verdict: &'static str,
    summary: &'a str,
    fab_house: &'a str,
    board_info: &'a serde_json::Value,
    /// Null means DRC did not run, and an issue says so. Never a zeroed-out
    /// object: this tool must not be able to imply a clean board it never
    /// checked.
    drc: &'a serde_json::Value,
    sources: &'a serde_json::Value,
    source_evidence: &'a serde_json::Value,
    /// `issues` holds the first `issues_shown` of `issues_count`, as
    /// `run_drc` reports `shown` and `truncated` beside its list.
    issues_count: usize,
    issues_shown: usize,
    issues_truncated: bool,
    issues: &'a [serde_json::Value],
}

/// The board's footprints that a BOM lists, and the references of those it
/// leaves out (`exclude_from_bom` or `dnp`), which are not bought.
fn bom_footprints(
    tree: &copperpour_sexp::SexpNode,
) -> (Vec<crate::fab::BomFootprint>, Vec<String>) {
    let property = |footprint: &copperpour_sexp::SexpNode, name: &str| {
        footprint
            .property_value(name)
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "~")
            .map(str::to_string)
    };
    let mut listed = Vec::new();
    let mut excluded = Vec::new();
    for footprint in tree.find_all("footprint") {
        // KiCad 7 and older keep the reference in `fp_text reference`.
        let reference = property(footprint, "Reference")
            .or_else(|| {
                footprint
                    .find_all("fp_text")
                    .into_iter()
                    .find(|text| {
                        text.get(1).and_then(copperpour_sexp::SexpNode::as_str) == Some("reference")
                    })
                    .and_then(|text| text.get(2))
                    .and_then(copperpour_sexp::SexpNode::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "?".to_string());
        let left_out = footprint.find("attr").is_some_and(|attr| {
            attr.children()
                .unwrap_or(&[])
                .iter()
                .any(|flag| matches!(flag.as_str(), Some("exclude_from_bom" | "dnp")))
        });
        if left_out {
            excluded.push(reference);
        } else {
            listed.push(crate::fab::BomFootprint {
                reference,
                lcsc: property(footprint, "LCSC"),
            });
        }
    }
    (listed, excluded)
}

async fn handle_estimate_cost(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let fab_house = args["fab_house"].as_str().unwrap_or("jlcpcb");
    let quantity = args["quantity"].as_u64().unwrap_or(5) as usize;

    info!(target: "copperpour_core::tools::manufacturing",
        board = %board.display(),
        fab_house = %fab_house,
        quantity = quantity,
        "[BETA] Estimating manufacturing cost"
    );

    let content = tokio::fs::read_to_string(&board).await?;
    let tree = copperpour_sexp::parser::parse_sexp(&content)?;

    // Count components
    let fps = tree.find_all("footprint");
    let component_count = fps.len();

    // The board's own copper count comes from its `(layers …)` table, through
    // the same function `get_board_info` uses (#461). A caller may still quote
    // at a different count, but the quote then says so instead of presenting
    // the requested number as the board's.
    let board_copper_layers = copperpour_sexp::layers::copper_layer_count(&tree);
    let requested_layers = args["layers"].as_u64().map(|n| n as usize);
    let copper_layers = requested_layers.unwrap_or(board_copper_layers);
    let mut warnings: Vec<String> = Vec::new();
    match requested_layers {
        Some(requested) if requested != board_copper_layers => warnings.push(format!(
            "quoted at {requested} copper layers, but the board file declares \
             {board_copper_layers}; this estimate does not describe the board as saved"
        )),
        _ => {}
    }
    if board_copper_layers == 0 {
        warnings.push(
            "the board file declares no copper layers (no `(layers …)` table was read); \
             the layer count could not be taken from the board"
                .to_string(),
        );
    }

    // A board without a readable outline keeps the 0 x 0 it always reported,
    // but now says why instead of passing it off as a size.
    let (width_mm, height_mm) = board_outline_size(&tree).unwrap_or_else(|| {
        warnings.push(
            "no complete board outline was read from Edge.Cuts (none is drawn, or one \
             of its graphics is malformed); width_mm and height_mm are reported as 0"
                .to_string(),
        );
        (0.0, 0.0)
    });

    let (bom_parts, excluded_from_bom) = bom_footprints(&tree);
    // Only the parts the BOM lists are bought and placed; a mounting hole or a
    // `dnp` part is not.
    let placed_count = bom_parts.len();
    let profile = crate::fab::profile(fab_house);
    let cost_model = profile.cost_model;
    let catalog_pricing = match cost_model.components {
        crate::fab::ComponentPrice::JlcpcbCatalog {
            average,
            extended_part_fee,
            fee_source,
        } => Some((
            crate::fab::jlcpcb::pricing::price_jlcpcb_components(
                args,
                ctx,
                &bom_parts,
                average,
                quantity as u64,
            )
            .await,
            average,
            extended_part_fee,
            fee_source,
        )),
        _ => None,
    };

    // Rough cost estimation based on fab house pricing models
    let pcb_cost = cost_model.pcb.cost(copper_layers, quantity);
    let assembly_cost = cost_model
        .assembly
        .as_ref()
        .map_or(0.0, |assembly| assembly.cost(placed_count, quantity));
    let component_est = match (&cost_model.components, &catalog_pricing) {
        (_, Some((pricing, ..))) => pricing.per_board * quantity as f64,
        (crate::fab::ComponentPrice::PerPart(price), None) => {
            placed_count as f64 * price * quantity as f64
        }
        _ => 0.0,
    };

    // Charged once per order for each unique Extended part, not per board.
    let extended_parts_fee = catalog_pricing
        .as_ref()
        .map_or(0.0, |(pricing, _, fee, _)| {
            pricing.extended_unique_parts as f64 * fee
        });
    let total = pcb_cost + assembly_cost + component_est + extended_parts_fee;

    let mut notes = vec![
        "Estimates are approximate — actual cost depends on board size, finish, and specific components"
            .to_string(),
    ];
    let approximate = cost_model.source.is_none();
    notes.push(match (
        profile.generic_note(fab_house),
        cost_model.source,
        &cost_model.assembly,
        &cost_model.components,
    ) {
        (Some(generic), _, _, _) => {
            format!("{generic}. It prices bare boards only, at rough figures with no cited source")
        }
        (None, Some(source), _, _) => source.to_string(),
        (None, None, None, crate::fab::ComponentPrice::None) => format!(
            "{} has no price model of its own: this estimate prices bare boards only, at rough generic figures with no cited source",
            fab_house.to_uppercase()
        ),
        (None, None, _, _) => format!(
            "{}'s PCB and assembly prices here are rough figures with no cited source",
            fab_house.to_uppercase()
        ),
    });
    let components = match &catalog_pricing {
        Some((pricing, average, _, fee_source)) => {
            #[cfg(feature = "jlcpcb")]
            notes.push(format!(
                "Parts with an LCSC field are priced from the local JLCPCB catalog, at the price break \
                 for the order's quantity of each; other parts at an average of \
                 ${average:.2}. components lists which is which; search_jlcpcb_parts \
                 finds an LCSC number for a part."
            ));
            #[cfg(not(feature = "jlcpcb"))]
            notes.push(format!(
                "Every part is priced at an average of ${average:.2}: this build of Copperpour \
                 has no JLCPCB parts catalog (built without the 'jlcpcb' feature)."
            ));
            notes.push(fee_source.to_string());
            json!({
                "catalog": pricing.catalog,
                "priced_from_catalog": pricing.priced_from_catalog,
                "estimated": pricing.estimated,
                "average_unit_price": average,
                "extended_unique_parts": pricing.extended_unique_parts,
                "excluded_from_bom": excluded_from_bom
            })
        }
        None => {
            // The generic prices, which OSH Park uses too, include no parts.
            if let crate::fab::ComponentPrice::PerPart(_) = cost_model.components {
                notes.push(format!(
                    "Component costs are rough averages per footprint; catalog prices are used only for jlcpcb, not {fab_house}"
                ));
            }
            json!({ "priced_from_catalog": [], "excluded_from_bom": excluded_from_bom })
        }
    };
    notes.push(format!(
        "Based on {} quantity from {}",
        quantity,
        fab_house.to_uppercase()
    ));

    debug!(target: "copperpour_core::tools::manufacturing",
        pcb_cost = pcb_cost,
        assembly_cost = assembly_cost,
        component_est = component_est,
        total = total,
        "[BETA] Cost estimate calculated"
    );

    let copper_layers_source = if requested_layers.is_some() {
        super::board_source::FROM_ARGUMENT
    } else if board_copper_layers > 0 {
        super::board_source::FROM_SAVED_BOARD
    } else {
        super::board_source::FROM_UNAVAILABLE
    };
    let mut body = json!({
        "fab_house": fab_house,
        "quantity": quantity,
        "board": {
            "width_mm": width_mm,
            "height_mm": height_mm,
            // What this estimate was priced at, and what the board itself
            // declares. They differ only when the caller passed `layers`.
            "copper_layers": copper_layers,
            "board_copper_layers": board_copper_layers,
            "component_count": component_count
        },
        "warnings": warnings,
        "components": components,
        "cost_estimate": {
            "pcb_fabrication": format!("${:.2}", pcb_cost),
            "smt_assembly": format!("${:.2}", assembly_cost),
            "components_estimate": format!("${:.2}", component_est),
            "extended_parts_fee": format!("${:.2}", extended_parts_fee),
            "total_estimate": format!("${:.2}", total),
            "per_board": format!("${:.2}", total / quantity as f64),
            // The PCB and assembly prices have no cited source (#209).
            "approximate": approximate
        },
        "notes": notes,
        "disclaimer": "BETA: Cost estimates are indicative only. Always confirm with the fab house's online quoting tool."
    });
    super::board_source::provenance(
        &mut body,
        json!({
            "board": super::board_source::FROM_SAVED_BOARD,
            "copper_layers": copper_layers_source,
            "cost_estimate": super::board_source::FROM_DERIVED,
        }),
        super::board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(CallToolResult::text(serde_json::to_string(&body).unwrap()))
}

#[cfg(all(test, feature = "jlcpcb"))]
mod order_link_tests {
    //! #208: the order link's checks run before its one request.

    use super::*;
    use crate::order_test_support::{ORDER_BOARD, ORDER_ENDPOINT, endpoint_responding};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn ctx() -> ToolContext {
        ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                kicad_cli: std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into()),
                ..Default::default()
            },
            Arc::new(crate::router::ToolRouter::empty()),
        )
    }

    fn body(result: &CallToolResult) -> serde_json::Value {
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    fn assert_upload_blocked(result: &CallToolResult) -> serde_json::Value {
        let refusal = body(result);
        assert!(result.is_error, "{refusal}");
        assert_eq!(refusal["uploaded"], false, "{refusal}");
        assert_eq!(refusal["upload_outcome"], "not_sent", "{refusal}");
        assert_eq!(refusal["message"], refusal["reason"], "{refusal}");
        assert_eq!(
            refusal["error"],
            json!({
                "kind": "plan_blocked",
                "operation": "generate_jlcpcb_order_link",
                "reasons": [refusal["reason"]]
            }),
            "{refusal}"
        );
        assert!(refusal.get("recovery").is_none(), "{refusal}");
        refusal
    }

    /// A local order endpoint: it counts the requests, keeps the last one,
    /// and answers as EasyEDA's does.
    async fn endpoint() -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<u8>>>) {
        endpoint_answering(
            "200 OK",
            r#"{"success":true,"code":0,"result":{"url":"https:\/\/jlcpcb.com\/quote\/eda?eadLink=2&uuid=f0f0&from=eda-pro&edaActivity=null","id":"f0f0"}}"#,
        )
        .await
    }

    async fn endpoint_answering(
        status: &str,
        answer: &str,
    ) -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<u8>>>) {
        endpoint_responding(Some(format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
            answer.len()
        )))
        .await
    }

    fn prepared_package() -> PackageBuild {
        PackageBuild {
            body: json!({
                "warnings": [],
                "board_source": "saved_file",
                "sources": {
                    "board": "saved_board",
                    "project_settings": "project_file",
                    "gerbers": "kicad_cli",
                    "drill": "kicad_cli",
                },
            })
            .to_string(),
            complete: true,
            board_files: Vec::new(),
            bom: None,
            cpl: None,
            snapshot: None,
            _staging: None,
        }
    }

    async fn prepared_order(source: &str, base: &str) -> CallToolResult {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, source).unwrap();
        upload_order_package(
            &json!({ "_order_base_url": base }),
            &ctx(),
            &board,
            false,
            true,
            prepared_package(),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_served_incomplete_package_refuses_before_any_request() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, ORDER_BOARD).unwrap();
        let cli = cli::test_support::noop_cli(dir.path());
        let (base, count, _) = endpoint().await;
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: cli.display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = ORDER_ENDPOINT
            .scope(
                base,
                handler.handle_message(json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": "generate_jlcpcb_order_link", "arguments": {
                        "board": board, "include_assembly": false, "skip_drc": true
                    }}
                })),
            )
            .await
            .unwrap()
            .result
            .unwrap();
        let result: CallToolResult = serde_json::from_value(response).unwrap();
        let refusal = assert_upload_blocked(&result);
        assert!(
            refusal["reason"]
                .as_str()
                .unwrap()
                .contains("package is incomplete"),
            "{refusal}"
        );
        assert!(
            refusal["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|warning| {
                    warning
                        .as_str()
                        .unwrap()
                        .starts_with("Gerber export failed:")
                }),
            "{refusal}"
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read_to_string(board).unwrap(), ORDER_BOARD);
    }

    #[tokio::test]
    async fn unavailable_drc_evidence_blocks_the_upload_before_any_request() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, ORDER_BOARD).unwrap();
        let (base, count, _) = endpoint().await;
        // The DRC output is the fourth argument on both platforms.
        let incomplete_cli = cli::test_support::write_script(
            dir.path(),
            "incomplete-drc",
            "#!/bin/sh\nprintf '%s\\n' '{\"violations\":[]}' > \"$4\"\n",
            "@echo {\"violations\":[]}>\"%~4\"\r\n",
        );
        let mut ctx = ctx();
        for (cli_path, reason) in [
            (dir.path().join("missing-kicad-cli"), "DRC could not run:"),
            (
                incomplete_cli,
                "kicad-cli did not report DRC's unconnected items",
            ),
        ] {
            ctx.config.kicad_cli = cli_path.display().to_string();
            let result = upload_order_package(
                &json!({ "_order_base_url": base }),
                &ctx,
                &board,
                false,
                false,
                prepared_package(),
            )
            .await
            .unwrap();
            let refusal = assert_upload_blocked(&result);
            assert!(
                refusal["reason"].as_str().unwrap().starts_with(reason),
                "{refusal}"
            );
            assert_eq!(count.load(Ordering::SeqCst), 0);
            assert_eq!(std::fs::read_to_string(&board).unwrap(), ORDER_BOARD);
        }
    }

    #[tokio::test]
    async fn order_link_reports_saved_snapshot_provenance() {
        let (base, count, _) = endpoint().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, ORDER_BOARD).unwrap();
        // No .kicad_pro on disk: `project_settings` is what the package observed.
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).unwrap();
        std::fs::write(&lock, "locked").unwrap();

        let result = upload_order_package(
            &json!({ "_order_base_url": base }),
            &ctx(),
            &board,
            false,
            true,
            prepared_package(),
        )
        .await
        .unwrap();
        let answer = body(&result);
        assert!(!result.is_error, "{answer}");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(answer["board_source"], "saved_file", "{answer}");
        assert_eq!(
            answer["sources"],
            json!({
                "board": "saved_board",
                "project_settings": "project_file",
                "gerbers": "kicad_cli",
                "drill": "kicad_cli",
                "drc": "unavailable",
            }),
            "{answer}"
        );
        assert_eq!(answer["source_evidence"]["board_state"], "saved_board");
        assert_eq!(
            answer["source_evidence"]["excludes_unsaved_editor_state"],
            true
        );
        assert_eq!(
            answer["source_evidence"]["reason"],
            "saved_snapshot_only_with_editor_lock"
        );
    }

    #[tokio::test]
    async fn order_link_reports_live_ipc_snapshot_provenance() {
        let (base, count, _) = endpoint().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, ORDER_BOARD).unwrap();

        let live_package = PackageBuild {
            body: json!({
                "warnings": [],
                "board_source": "stable_live_ipc_snapshot",
                "sources": {
                    "board": "ipc",
                    "project_settings": "unavailable",
                    "gerbers": "kicad_cli",
                    "drill": "kicad_cli",
                },
            })
            .to_string(),
            complete: true,
            board_files: Vec::new(),
            bom: None,
            cpl: None,
            snapshot: Some(crate::fab::jlcpcb::midpoints::Snapshot {
                contents: ORDER_BOARD.to_owned(),
                midpoints: std::collections::BTreeMap::new(),
                hand_fitted: std::collections::BTreeSet::new(),
            }),
            _staging: None,
        };

        let result = upload_order_package(
            &json!({ "_order_base_url": base }),
            &ctx(),
            &board,
            false,
            true,
            live_package,
        )
        .await
        .unwrap();
        let answer = body(&result);
        assert!(!result.is_error, "{answer}");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            answer["board_source"], "stable_live_ipc_snapshot",
            "{answer}"
        );
        assert_eq!(
            answer["sources"],
            json!({
                "board": "ipc",
                "project_settings": "unavailable",
                "gerbers": "kicad_cli",
                "drill": "kicad_cli",
                "drc": "unavailable",
            }),
            "{answer}"
        );
        assert_eq!(answer["source_evidence"]["board_state"], "ipc");
        assert_eq!(
            answer["source_evidence"]["excludes_unsaved_editor_state"],
            false
        );
        assert_eq!(answer["source_evidence"]["reason"], serde_json::Value::Null);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn order_link_with_assembly_and_drc_reports_all_domain_sources() {
        use std::os::unix::fs::PermissionsExt;
        let (base, count, _) = endpoint().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, ORDER_BOARD).unwrap();

        let bom_path = dir.path().join("BOM-order.csv");
        std::fs::write(
            &bom_path,
            "Designator,Value,Footprint,MPN,Manufacturer,LCSC,Quantity\nR1,10k,R_0402,RC0402,Yageo,C25744,1\n",
        )
        .unwrap();

        let fake_cli = dir.path().join("fake-drc-cli.sh");
        std::fs::write(
            &fake_cli,
            "#!/bin/sh\n\
             sub2=\"${2:-}\"\n\
             out=\"\"\n\
             while [ \"$#\" -gt 0 ]; do\n\
               if [ \"$1\" = \"--output\" ] || [ \"$1\" = \"-o\" ]; then out=\"$2\"; shift 2; else shift; fi\n\
             done\n\
             if [ \"$sub2\" = \"drc\" ]; then\n\
               printf '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}\\n' > \"$out\"\n\
             else\n\
               printf 'Ref,Val,Package,PosX,PosY,Rot,Side\\nR1,10k,R_0402,100.0,-50.0,0.0,top\\n' > \"$out\"\n\
             fi\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake_cli).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_cli, perms).unwrap();

        let mut midpoints = std::collections::BTreeMap::new();
        midpoints.insert(
            "R1".to_string(),
            crate::fab::jlcpcb::midpoints::Midpoint {
                designator: "R1".to_string(),
                anchor_x_mm: 100.0,
                anchor_y_mm: 50.0,
                midpoint_x_mm: 100.0,
                midpoint_y_mm: 50.0,
                algorithm: "kicad_ipc_pad_bbox_union",
                pad_count: 2,
                pin1_mm: Some((99.5, 50.0)),
                smd: true,
            },
        );
        let cpl_path = dir.path().join("CPL-order.csv");
        let cpl = crate::fab::jlcpcb::export_jlcpcb_cpl(
            fake_cli.to_str().unwrap(),
            &board,
            &cpl_path,
            "both",
            None,
            &midpoints,
        )
        .await
        .unwrap();
        let live_package = PackageBuild {
            body: json!({
                "warnings": [],
                "board_source": "stable_live_ipc_snapshot",
                "sources": {
                    "board": "ipc",
                    "project_settings": "unavailable",
                    "gerbers": "kicad_cli",
                    "drill": "kicad_cli",
                    "schematic": "saved_schematic",
                    "bom": "kicad_cli",
                    "positions": "derived",
                },
                "source_evidence": {
                    "board_state": "ipc",
                    "excludes_unsaved_editor_state": false,
                    "reason": null,
                    "detail": "KiCad answered for the exact requested board over its IPC API.",
                    "schematic": {
                        "schematic_state": "saved_schematic",
                        "excludes_unsaved_editor_state": true,
                        "reason": "saved_snapshot_only_with_editor_lock",
                        "detail": "This tool inspects the saved files on disk without consulting KiCad IPC, and the sibling lock '.~order.kicad_sch.lck' is present; any unsaved editor changes are excluded.",
                    },
                },
            })
            .to_string(),
            complete: true,
            board_files: Vec::new(),
            bom: Some(bom_path),
            cpl: Some(cpl),
            snapshot: Some(crate::fab::jlcpcb::midpoints::Snapshot {
                contents: ORDER_BOARD.to_owned(),
                midpoints,
                hand_fitted: std::collections::BTreeSet::new(),
            }),
            _staging: None,
        };

        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                kicad_cli: fake_cli.to_string_lossy().into_owned(),
                ..Default::default()
            },
            Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = upload_order_package(
            &json!({ "_order_base_url": base }),
            &ctx,
            &board,
            true,
            false,
            live_package,
        )
        .await
        .unwrap();
        let answer = body(&result);
        assert!(!result.is_error, "{answer}");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            answer["sources"],
            json!({
                "board": "ipc",
                "project_settings": "unavailable",
                "gerbers": "kicad_cli",
                "drill": "kicad_cli",
                "drc": "kicad_cli",
                "schematic": "saved_schematic",
                "bom": "kicad_cli",
                "positions": "derived",
            }),
            "{answer}"
        );
        assert_eq!(answer["source_evidence"]["board_state"], "ipc");
        assert_eq!(
            answer["source_evidence"]["excludes_unsaved_editor_state"],
            false
        );
        assert_eq!(
            answer["source_evidence"]["schematic"]["schematic_state"], "saved_schematic",
            "{answer}"
        );
        assert_eq!(
            answer["source_evidence"]["schematic"]["excludes_unsaved_editor_state"], true,
            "{answer}"
        );
        assert_eq!(
            answer["source_evidence"]["schematic"]["reason"],
            "saved_snapshot_only_with_editor_lock",
            "{answer}"
        );
    }

    #[tokio::test]
    async fn a_zero_size_outline_refuses_before_any_request() {
        // Collapse the four Edge.Cuts lines of a KiCad-authored fixture;
        // retain the actual board format and layer declarations.
        let mut source = ORDER_BOARD.to_owned();
        for tag in ["start", "end"] {
            for point in ["80 30", "130 30", "130 70", "80 70"] {
                source = source.replace(&format!("({tag} {point})"), &format!("({tag} 0 0)"));
            }
        }
        let tree = copperpour_sexp::parse_sexp(&source).unwrap();
        assert_eq!(board_outline_size(&tree), Some((0.0, 0.0)));
        let (base, count, _) = endpoint().await;
        let result = prepared_order(&source, &base).await;
        let refusal = assert_upload_blocked(&result);
        assert!(
            refusal["reason"].as_str().unwrap().contains("outline"),
            "{refusal}"
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    /// Orders the board twice through `tools/call`, uploading to `base`, and
    /// returns the second failure after checking that both were captured
    /// alike and left the board alone. Core checks that they share one report.
    async fn served_order_failure(base: String) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, ORDER_BOARD).unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: crate::order_test_support::board_files_cli(dir.path(), true)
                .display()
                .to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let order = || {
            super::package_export_option_tests::call_served(
                &handler,
                "generate_jlcpcb_order_link",
                json!({ "board": board, "include_assembly": false, "skip_drc": true }),
            )
        };
        let result = ORDER_ENDPOINT
            .scope(base, async {
                order().await;
                order().await
            })
            .await;
        let failure = body(&result);
        assert!(result.is_error, "{failure}");
        assert_eq!(failure["message"], failure["reason"], "{failure}");
        assert_eq!(failure["error"]["reason"], failure["reason"], "{failure}");
        super::package_export_option_tests::assert_reported(
            &reporter,
            "generate_jlcpcb_order_link",
            &failure,
            2,
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), ORDER_BOARD);
        failure
    }

    /// The files reached EasyEDA, or may have, without a link: the outcome
    /// names the endpoint that holds them and stays reportable.
    fn assert_sent_outcome_uncertain(
        failure: &serde_json::Value,
        base: &str,
        request: &std::sync::Mutex<Vec<u8>>,
    ) {
        let order_id = failure["order_id"].as_str().unwrap();
        assert_eq!(order_id.len(), 32, "{failure}");
        let request = String::from_utf8_lossy(&request.lock().unwrap()).into_owned();
        let target = request
            .strip_prefix("POST ")
            .and_then(|line| line.split_once(' '))
            .map(|(target, _)| target)
            .unwrap();
        assert!(target.contains(order_id), "{target}");
        assert_eq!(
            failure["error"]["kind"], "mutation_outcome_uncertain",
            "{failure}"
        );
        assert_eq!(
            failure["error"]["operation"], "generate_jlcpcb_order_link",
            "{failure}"
        );
        assert_eq!(
            failure["error"]["path"],
            format!("{base}{target}"),
            "{failure}"
        );
        assert_eq!(failure["order_url"], serde_json::Value::Null, "{failure}");
    }

    #[tokio::test]
    async fn a_failed_answer_after_receiving_the_files_is_uncertain() {
        for (response, status, diagnostic) in [
            (
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                500,
                "answered 500",
            ),
            // The headers arrive and the body is cut short.
            (
                "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{",
                200,
                "its response body could not be read",
            ),
        ] {
            let (base, count, request) = endpoint_responding(Some(response.into())).await;
            let failure = served_order_failure(base.clone()).await;
            assert_sent_outcome_uncertain(&failure, &base, &request);
            assert_eq!(failure["uploaded"], true, "{failure}");
            assert_eq!(failure["upload_outcome"], "sent");
            assert_eq!(failure["http_status"], status);
            assert_eq!(
                failure["recovery"],
                "The files were sent. Keep order_id and inspect the response before starting another upload."
            );
            assert!(
                failure["reason"].as_str().unwrap().contains(diagnostic),
                "{failure}"
            );
            assert_eq!(count.load(Ordering::SeqCst), 2);
            assert!(String::from_utf8_lossy(&request.lock().unwrap()).contains("name=\"gerber\""));
        }
    }

    #[tokio::test]
    async fn an_answer_without_a_link_after_receiving_the_files_reports_sent() {
        let (base, count, request) =
            endpoint_answering("200 OK", r#"{"success":true,"result":{}}"#).await;
        let failure = served_order_failure(base.clone()).await;
        assert_sent_outcome_uncertain(&failure, &base, &request);
        assert_eq!(failure["uploaded"], true, "{failure}");
        assert_eq!(failure["upload_outcome"], "sent");
        assert_eq!(
            failure["recovery"],
            crate::fab::jlcpcb::order::SENT_RECOVERY
        );
        assert!(failure["reason"].as_str().unwrap().contains("has no link"));
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    /// #69: the order link's package is gone once it answers, so the
    /// placement summary it repeats names no evidence file; the rest stays.
    #[tokio::test]
    async fn the_order_link_repeats_the_placement_summary_without_its_file() {
        let (base, count, _) = endpoint().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(&board, ORDER_BOARD).unwrap();
        let mut package = prepared_package();
        package.body = json!({
            "warnings": [],
            "board_source": "saved_file",
            "placement_orientation": {
                "status": "PREVIEW_REQUIRED",
                "evidence_path": dir.path().join("package/CPL-order.orientation.json"),
                "geometry_count": 2,
            },
        })
        .to_string();
        let result = upload_order_package(
            &json!({ "_order_base_url": base }),
            &ctx(),
            &board,
            false,
            true,
            package,
        )
        .await
        .unwrap();
        let answer = body(&result);
        assert!(!result.is_error, "{answer}");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            answer["placement_orientation"],
            json!({ "status": "PREVIEW_REQUIRED", "geometry_count": 2 })
        );
    }

    #[tokio::test]
    async fn a_lost_response_after_receiving_the_files_reports_uncertainty() {
        let (base, count, request) = endpoint_responding(None).await;
        let failure = served_order_failure(base.clone()).await;
        assert_sent_outcome_uncertain(&failure, &base, &request);
        assert!(failure.get("uploaded").is_some(), "{failure}");
        assert_eq!(failure["uploaded"], serde_json::Value::Null, "{failure}");
        assert_eq!(failure["upload_outcome"], "uncertain");
        assert!(
            failure["recovery"]
                .as_str()
                .unwrap()
                .contains("Do not retry automatically")
        );
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_unreachable_endpoint_reports_not_sent() {
        // Reserve the port without listening so connections are refused.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
        let address = socket.local_addr().unwrap();
        let failure = served_order_failure(format!("http://{address}")).await;
        let bind_error = std::net::TcpListener::bind(address)
            .expect_err("the upload endpoint's port must stay reserved");
        assert_eq!(bind_error.kind(), std::io::ErrorKind::AddrInUse);
        assert_eq!(failure["error"]["kind"], "handler_error", "{failure}");
        assert_eq!(failure["uploaded"], false, "{failure}");
        assert_eq!(failure["upload_outcome"], "not_sent");
        assert_eq!(
            failure["recovery"],
            "Correct the failure before retrying the upload."
        );
    }

    #[tokio::test]
    async fn an_assembly_order_needs_the_schematic() {
        let result =
            handle_generate_jlcpcb_order_link(&json!({ "board": "/no/board.kicad_pcb" }), &ctx())
                .await
                .unwrap();
        assert!(result.is_error);
        assert_eq!(
            body(&result)["error"]["field"],
            "schematic",
            "{:?}",
            body(&result)
        );

        // One that is not there is the package's own refusal (#1571).
        let result = handle_generate_jlcpcb_order_link(
            &json!({ "board": "/no/board.kicad_pcb", "schematic": "/no/board.kicad_sch" }),
            &ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        let missing_body = body(&result);
        assert_eq!(
            missing_body["error"]["kind"], "file_not_found",
            "{missing_body}"
        );
        assert_eq!(
            missing_body["error"]["path"], "/no/board.kicad_sch",
            "{missing_body}"
        );

        // The order link forwards the policy path to the package, which
        // refuses a policy file that is not there (#1571).
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("board.kicad_sch");
        std::fs::write(&schematic, "(kicad_sch)").unwrap();
        let policy = dir.path().join("missing-policy.json");
        let result = handle_generate_jlcpcb_order_link(
            &json!({ "board": "/no/board.kicad_pcb", "schematic": schematic,
                     "jlcpcb_cpl_corrections_path": policy }),
            &ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        let policy_body = body(&result);
        assert_eq!(
            policy_body["error"]["kind"], "file_not_found",
            "{policy_body}"
        );
        assert_eq!(
            policy_body["error"]["path"],
            policy.display().to_string(),
            "{policy_body}"
        );
    }

    fn report(violations: serde_json::Value, unconnected: serde_json::Value) -> cli::DrcReport {
        serde_json::from_value(json!({
            "violations": violations,
            "unconnected_items": unconnected,
            "schematic_parity": null,
        }))
        .unwrap()
    }

    fn violation(severity: &str, rule: &str) -> serde_json::Value {
        json!({ "severity": severity, "description": rule, "rule": rule, "pos": null, "items": [] })
    }

    /// Errors refuse the upload; warnings don't.
    #[test]
    fn drc_errors_refuse_the_upload() {
        assert!(
            drc_refusal(&report(
                json!([violation("warning", "silk_overlap")]),
                json!([])
            ))
            .is_none()
        );
        let refused = drc_refusal(&report(
            json!([
                violation("error", "clearance"),
                violation("warning", "silk_overlap")
            ]),
            json!([violation("error", "unconnected_items")]),
        ))
        .unwrap();
        let refusal = assert_upload_blocked(&refused);
        assert_eq!(refusal["drc_error_count"], 2, "{refusal}");
        assert_eq!(refusal["drc_errors"][0]["rule"], "clearance", "{refusal}");
    }

    /// DRC checks the board that was exported, the live snapshot with its
    /// unsaved edits, with the project's settings and custom rules beside it.
    #[tokio::test]
    async fn drc_checks_the_exported_board_with_the_projects_rules() {
        let project = tempfile::tempdir().unwrap();
        let board = project.path().join("b.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb saved)").unwrap();
        std::fs::write(project.path().join("b.kicad_dru"), "(version 1)").unwrap();
        std::fs::write(project.path().join("b.kicad_pro"), "{}").unwrap();
        let staging = tempfile::tempdir().unwrap();
        let staged = stage_board_for_drc(&board, "(kicad_pcb live)", staging.path())
            .await
            .unwrap();
        assert!(staged.starts_with(staging.path()), "{}", staged.display());
        assert_eq!(
            std::fs::read_to_string(&staged).unwrap(),
            "(kicad_pcb live)"
        );
        for (extension, contents) in [("kicad_dru", "(version 1)"), ("kicad_pro", "{}")] {
            let beside = staged.with_extension(extension);
            assert_eq!(std::fs::read_to_string(beside).unwrap(), contents);
        }
    }

    const CLEAN_BOARD: &str = "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
        (general (thickness 1.6))\n(paper \"A4\")\n\
        (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (36 \"B.SilkS\" user \"B.Silkscreen\")\n\
        (37 \"F.SilkS\" user \"F.Silkscreen\") (38 \"B.Mask\" user) (39 \"F.Mask\" user) (44 \"Edge.Cuts\" user))\n\
        (setup (pad_to_mask_clearance 0))\n(net 0 \"\")\n\
        (gr_rect (start 100 100) (end 150 140) (stroke (width 0.1) (type default)) (fill none) (layer \"Edge.Cuts\"))\n)\n";

    /// A PCB-only order of a clean board: DRC passes, and the one request
    /// carries the zipped Gerbers and the board's size and layers.
    #[tokio::test]
    #[ignore = "needs a real kicad-cli: KICAD_CLI=/path/to/kicad-cli"]
    async fn a_clean_board_uploads_once_and_gets_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clean.kicad_pcb");
        std::fs::write(&board, CLEAN_BOARD).unwrap();
        let (base, count, last) = endpoint().await;
        let result = handle_generate_jlcpcb_order_link(
            &json!({ "board": board, "include_assembly": false, "quantity": 10, "_order_base_url": base }),
            &ctx(),
        )
        .await
        .unwrap();
        let answer = body(&result);
        assert!(!result.is_error, "{answer}");
        assert_eq!(
            answer["order_url"],
            "https://jlcpcb.com/quote/eda?eadLink=2&uuid=f0f0&from=eda-pro&edaActivity=null"
        );
        assert_eq!(answer["upload_id"], "f0f0");
        assert_eq!(answer["drc"]["errors"], 0, "{answer}");
        assert_eq!(
            answer["board"],
            json!({ "width_mm": 50.0, "length_mm": 40.0, "copper_layers": 2 })
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let request = String::from_utf8_lossy(&last.lock().unwrap()).into_owned();
        assert!(
            request.contains("name=\"gerber\"; filename=\"blob\"\r\nContent-Type: application/zip")
        );
        assert!(!request.contains("name=\"bom\""));
        for (field, value) in [
            ("layer", "2"),
            ("width", "50"),
            ("length", "40"),
            ("qty", "10"),
        ] {
            assert!(
                request.contains(&format!("name=\"{field}\"\r\n\r\n{value}\r\n")),
                "{field}"
            );
        }
    }

    /// The whole order against a board open in KiCad. Set
    /// `COPPERPOUR_LIVE_ORDER_BOARD` and `COPPERPOUR_LIVE_ORDER_SCHEMATIC`,
    /// `KICAD_API_SOCKET` and `KICAD_CLI`. It posts to a local endpoint
    /// unless `COPPERPOUR_LIVE_ORDER_UPLOAD=1`, which uploads the board to
    /// EasyEDA and JLCPCB for real; `COPPERPOUR_LIVE_ORDER_SKIP_DRC=1` skips
    /// DRC. Nothing is ordered either way.
    #[tokio::test]
    #[ignore = "needs a board open in KiCad; see the comment"]
    async fn live_order_of_the_open_board() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                kicad_cli: var("KICAD_CLI"),
                ipc_address: var("KICAD_API_SOCKET"),
                ..Default::default()
            },
            Arc::new(crate::router::ToolRouter::empty()),
        );
        let mut args = json!({
            "board": var("COPPERPOUR_LIVE_ORDER_BOARD"),
            "schematic": var("COPPERPOUR_LIVE_ORDER_SCHEMATIC"),
            "skip_drc": std::env::var("COPPERPOUR_LIVE_ORDER_SKIP_DRC").is_ok_and(|value| value == "1"),
        });
        let local =
            std::env::var("COPPERPOUR_LIVE_ORDER_UPLOAD").map_or(true, |value| value != "1");
        let mut last = None;
        if local {
            let (base, _, request) = endpoint().await;
            args["_order_base_url"] = json!(base);
            last = Some(request);
        }
        let result = handle_generate_jlcpcb_order_link(&args, &ctx)
            .await
            .unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&body(&result)).unwrap());
        if let Some(request) = last {
            let request = request.lock().unwrap().clone();
            if let Some(at) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                let out = std::env::temp_dir().join("copperpour-live-order-request.bin");
                std::fs::write(&out, &request[at + 4..]).unwrap();
                eprintln!("request body written to {}", out.display());
            }
        }
    }

    /// DRC's errors refuse the upload: no request is made.
    #[tokio::test]
    #[ignore = "needs a real kicad-cli: KICAD_CLI=/path/to/kicad-cli"]
    async fn drc_errors_refuse_before_any_request() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("drc_ownership_j1.kicad_pcb");
        std::fs::write(
            &board,
            include_str!("../../../copperpour-core/tests/fixtures/drc_ownership_j1.kicad_pcb"),
        )
        .unwrap();
        let (base, count, _) = endpoint().await;
        let result = handle_generate_jlcpcb_order_link(
            &json!({ "board": board, "include_assembly": false, "_order_base_url": base }),
            &ctx(),
        )
        .await
        .unwrap();
        let refusal = assert_upload_blocked(&result);
        assert_eq!(refusal["drc_error_count"], 4, "{refusal}");
        assert_eq!(count.load(Ordering::SeqCst), 0, "no request may be made");
    }
}

#[cfg(test)]
mod package_export_option_tests {
    use super::*;
    use crate::order_test_support::board_files_cli;

    use copperpour_tool_api::test_support::result_json;

    /// A schematic KiCad saved, for a package that needs one: the stand-in
    /// kicad-cli never reads it.
    const SCHEMATIC: &str =
        include_str!("../../../copperpour-core/tests/fixtures/pin_net_names_sub_kicad10.kicad_sch");

    #[test]
    fn package_schema_exposes_applied_gerber_and_position_options() {
        let package = tools::<crate::tools::Standalone>()
            .into_iter()
            .find(|tool| tool.name == "export_manufacturing_package")
            .unwrap();
        let properties = &package.input_schema["properties"];
        assert_eq!(properties["gerber_layers"]["items"]["type"], "string");
        assert_eq!(properties["position_units"]["enum"], json!(["mm", "in"]));
        assert_eq!(
            properties["position_side"]["enum"],
            json!(["front", "back", "both"])
        );
        assert_eq!(properties["jlcpcb_cpl_corrections_path"]["type"], "string");
    }

    /// #69: a malformed `limit` is refused before anything is written.
    #[tokio::test]
    async fn a_malformed_limit_is_refused_before_any_output() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("package");
        for limit in [json!(-1), json!(1.5), json!("50")] {
            let result = handle_export_manufacturing_package(
                &json!({
                    "board": dir.path().join("board.kicad_pcb"),
                    "output_dir": output,
                    "limit": limit
                }),
                &ToolContext::<crate::tools::Standalone>::new(
                    crate::tools::ServerConfig::default(),
                    std::sync::Arc::new(crate::router::ToolRouter::empty()),
                ),
            )
            .await
            .unwrap();
            assert!(result.is_error, "{limit}");
            let refused = result_json(&result);
            assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused}");
            assert_eq!(refused["error"]["field"], "limit", "{refused}");
        }
        assert!(!output.exists());
    }

    pub(super) fn assert_reported(
        reporter: &crate::test_support::RecordingCaptureSink,
        tool: &str,
        failure: &serde_json::Value,
        count: usize,
    ) {
        let reports = reporter.captured();
        assert_eq!(reports.len(), count, "{failure}");
        assert_eq!(reports[0].tool, tool);
        assert_eq!(reports[0].error_kind, failure["error"]["kind"], "{failure}");
        assert!(
            reports.iter().all(|report| report == &reports[0]),
            "{reports:#?}"
        );
    }

    pub(super) async fn call_served(
        handler: &crate::mcp::handler::McpHandler,
        tool: &str,
        arguments: serde_json::Value,
    ) -> CallToolResult {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .unwrap();
        serde_json::from_value(response.result.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn package_is_an_error_when_cli_success_produces_no_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("live_ipc.kicad_pcb");
        // Real KiCad 9 output, as required for tests that parse board layers.
        std::fs::write(
            &board,
            include_str!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb"),
        )
        .unwrap();
        let cli = crate::tools::cli::test_support::noop_cli(dir.path());
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                kicad_cli: cli.display().to_string(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );

        let result = handle_export_manufacturing_package(
            &json!({
                "board": board.display().to_string(),
                "output_dir": dir.path().join("package").display().to_string(),
                "include_assembly": false
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error, "incomplete package must fail closed");
        let body = result_json(&result);
        assert_eq!(body["complete"], false);
        assert_eq!(body["files"], json!([]));
        assert!(body["warnings"].as_array().unwrap().len() >= 2, "{body}");
        assert!(
            body["next_steps"]
                .as_str()
                .unwrap()
                .starts_with("Do not upload")
        );
    }

    /// The Gerbers land and the drill export fails: the served error still
    /// lists what was written, and stays reportable.
    #[tokio::test]
    async fn an_incomplete_package_reports_its_written_files() {
        const DRILL_FAILED: &str = "the package is incomplete (failed: drill_export): resolve its warnings and export again";
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
            ),
        )
        .unwrap();
        let output = dir.path().join("package");
        let args = json!({ "board": board, "output_dir": output, "include_assembly": false });
        let config = crate::tools::ServerConfig {
            kicad_cli: board_files_cli(dir.path(), false).display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        };
        let handler = crate::test_handler(config.clone()).await.unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let result = call_served(&handler, "export_manufacturing_package", args.clone()).await;
        assert!(result.is_error);
        let body = result_json(&result);
        assert_eq!(
            body["error"],
            json!({ "kind": "handler_error", "reason": DRILL_FAILED }),
            "{body}"
        );
        assert_eq!(body["message"], DRILL_FAILED, "{body}");
        assert_reported(&reporter, "export_manufacturing_package", &body, 1);
        assert_eq!(body["complete"], false);
        let files = body["files"].as_array().unwrap();
        assert!(!files.is_empty(), "{body}");
        for file in files {
            let written = output.join(file.as_str().unwrap());
            assert!(
                std::fs::read_to_string(&written)
                    .unwrap()
                    .starts_with("G04 ")
            );
        }
        assert!(
            body["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|warning| warning.as_str().unwrap().starts_with("Drill export failed")),
            "{body}"
        );
        assert!(
            body["next_steps"]
                .as_str()
                .unwrap()
                .starts_with("Do not upload")
        );

        // The verdict still comes first (#69); a served notice can re-sort
        // the keys, so read the handler's own text.
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            config,
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let direct = handle_export_manufacturing_package(&args, &ctx)
            .await
            .unwrap();
        let crate::mcp::protocol::ToolContent::Text { text } = &direct.content[0] else {
            panic!("expected text");
        };
        assert!(
            text.starts_with(r#"{"complete":false,"summary":"#),
            "{text}"
        );
    }

    /// #2052: files an earlier export or the user left in the folder are named
    /// in a warning and kept; a file this run rewrote is not among them.
    #[tokio::test]
    async fn a_reused_output_dir_names_the_files_this_run_did_not_write() {
        fn relative_files(root: &std::path::Path) -> std::collections::BTreeSet<String> {
            [root.to_path_buf(), root.join("gerbers")]
                .iter()
                .flat_map(|dir| std::fs::read_dir(dir).unwrap())
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.is_file())
                .map(|path| {
                    let path = path.strip_prefix(root).unwrap();
                    path.to_str().unwrap().replace('\\', "/")
                })
                .collect()
        }
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
            ),
        )
        .unwrap();
        let output = dir.path().join("package");
        let export = async |cli: PathBuf, output: &std::path::Path, layers: &[&str]| {
            let ctx = ToolContext::<crate::tools::Standalone>::new(
                crate::tools::ServerConfig {
                    kicad_cli: cli.display().to_string(),
                    ..Default::default()
                },
                std::sync::Arc::new(crate::router::ToolRouter::empty()),
            );
            let args = json!({ "board": board, "output_dir": output, "gerber_layers": layers,
                               "include_assembly": false });
            result_json(
                &handle_export_manufacturing_package(&args, &ctx)
                    .await
                    .unwrap(),
            )
        };
        let warning = |count: usize, names: &str| {
            json!(format!(
                "Files already in output_dir that this run did not write ({count}): {names}. \
                 They were left in place; do not upload them with this package."
            ))
        };

        let cli = |drill| board_files_cli(dir.path(), drill);
        let fresh = export(cli(true), &output, &["F.Cu", "B.Cu"]).await;
        assert_eq!(fresh["warnings"], json!([]), "{fresh}");

        // The next revision has one Gerber layer less.
        std::fs::write(output.join("bom.csv"), "old").unwrap();
        std::fs::create_dir(output.join("photos")).unwrap();
        std::fs::write(output.join("photos/top.jpg"), "photo").unwrap();
        let before = relative_files(&output);
        let again = export(cli(true), &output, &["F.Cu"]).await;
        assert_eq!(again["complete"], true, "{again}");
        let written: Vec<String> = serde_json::from_value(again["files"].clone()).unwrap();
        assert_eq!(written.len(), 2, "one Gerber and one drill file: {again}");
        let old: Vec<_> = before
            .iter()
            .filter(|file| !written.contains(file))
            .cloned()
            .collect();
        assert_eq!(old.len(), 2, "bom.csv and the other Gerber: {old:?}");
        assert_eq!(
            again["warnings"],
            json!([warning(2, &old.join(", "))]),
            "{again}"
        );
        assert_eq!(relative_files(&output), before, "nothing was deleted");

        // A failed drill export leaves the earlier drill file: an old file too.
        for n in 10..30 {
            std::fs::write(output.join(format!("a{n}.txt")), "note").unwrap();
        }
        let failed = export(cli(false), &output, &["F.Cu"]).await;
        assert_eq!(
            failed["error"]["reason"],
            "the package is incomplete (failed: drill_export): resolve its warnings and export again",
            "{failed}"
        );
        let names: Vec<_> = (10..30).map(|n| format!("a{n}.txt")).collect();
        assert_eq!(
            failed["warnings"][1],
            warning(23, &format!("{} and 3 more", names.join(", "))),
            "{failed}"
        );

        // Files written twice with one modification time, as two quick exports
        // to a drive with a coarse clock do, are still this run's.
        #[cfg(unix)]
        {
            let output = dir.path().join("coarse");
            let script = format!(
                "#!/bin/sh\n'{}' \"$@\" || exit 1\n\
                 for out in \"$5\" \"$6\"; do\n\
                 if [ -d \"$out\" ]; then touch -t 200001010000 \"$out\"/*; fi\ndone\n",
                cli(true).display()
            );
            let coarse = crate::tools::cli::test_support::write_script(
                dir.path(),
                "coarse-clock-cli",
                &script,
                "",
            );
            for _ in 0..2 {
                let body = export(coarse.clone(), &output, &["F.Cu"]).await;
                assert_eq!(body["complete"], true, "{body}");
                assert_eq!(body["warnings"], json!([]), "{body}");
            }
        }
    }

    /// #1370: "JLCPCB" gets JLCPCB's profile, and a fab house without a
    /// profile of its own is told that it got the generic one.
    #[tokio::test]
    async fn the_summary_names_the_generic_profile_only_when_it_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
            ),
        )
        .unwrap();
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                kicad_cli: board_files_cli(dir.path(), true).display().to_string(),
                ..Default::default()
            },
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let summary = |fab_house: &'static str| {
            let args = json!({
                "board": board,
                "output_dir": dir.path().join(fab_house),
                "fab_house": fab_house,
                "include_assembly": false
            });
            let ctx = &ctx;
            async move {
                let body = result_json(
                    &handle_export_manufacturing_package(&args, ctx)
                        .await
                        .unwrap(),
                );
                assert_eq!(body["complete"], true, "{body}");
                body["summary"].as_str().unwrap().to_string()
            }
        };

        let jlcpcb = summary("JLCPCB").await;
        assert!(!jlcpcb.contains("generic"), "{jlcpcb}");
        let other = summary("Acme").await;
        assert!(
            other.ends_with(" fab_house 'Acme' uses the generic fab profile: only jlcpcb, oshpark, pcbway have profiles of their own."),
            "{other}"
        );
    }

    #[tokio::test]
    async fn served_jlcpcb_export_preserves_unserved_binding_evidence() {
        assert_unserved_midpoint_binding("export_manufacturing_package").await;
    }

    #[cfg(feature = "jlcpcb")]
    #[tokio::test]
    async fn served_jlcpcb_order_link_preserves_unserved_binding_evidence() {
        assert_unserved_midpoint_binding("generate_jlcpcb_order_link").await;
    }

    async fn assert_unserved_midpoint_binding(tool: &str) {
        use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
        use std::sync::{Arc, Mutex};

        for (status, cause) in [
            (ApiStatusCode::AsUnhandled, "no_pcb_editor_at_endpoint"),
            (ApiStatusCode::AsUnimplemented, "unknown"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("live_ipc.kicad_pcb");
            let original =
                include_str!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb");
            std::fs::write(&board, original).unwrap();
            let schematic = dir.path().join("board.kicad_sch");
            std::fs::write(&schematic, SCHEMATIC).unwrap();
            let output = dir.path().join("package");
            let launched = dir.path().join("cli-started");
            let cli = crate::tools::cli::test_support::write_script(
                dir.path(),
                "midpoint-start-probe",
                &format!("#!/bin/sh\n: > '{}'\nexit 1\n", launched.display()),
                &format!(
                    "@echo off\r\ntype nul > \"{}\"\r\nexit /b 1\r\n",
                    launched.display()
                ),
            );
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = seen.clone();
            let server =
                crate::test_support::MockIpcServer::spawn("midpoint-binding", move |req| {
                    log.lock().unwrap().push(req.message.unwrap().type_url);
                    ApiResponse {
                        header: None,
                        status: Some(ApiResponseStatus {
                            status: status as i32,
                            error_message: String::new(),
                        }),
                        message: None,
                    }
                });
            let handler = crate::test_handler(crate::tools::ServerConfig {
                ipc_address: server.address().into(),
                kicad_cli: cli.display().to_string(),
                eager_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            let arguments = if tool == "export_manufacturing_package" {
                json!({"board":board,"output_dir":output,"fab_house":"jlcpcb",
                       "schematic":schematic,
                       "include_assembly":true,"gerber_layers":["F.Cu"]})
            } else {
                json!({"board":board,"schematic":schematic,
                       "include_assembly":true})
            };
            let response = handler
                .handle_message(json!({
                    "jsonrpc":"2.0","id":589,"method":"tools/call","params":{
                        "name":tool,"arguments":arguments
                    }
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            let log = seen.lock().unwrap();
            assert_eq!(log.len(), 1, "{log:?}");
            assert!(
                log[0].ends_with("/kiapi.common.commands.GetOpenDocuments"),
                "{log:?}"
            );
            assert!(
                !launched.exists(),
                "{tool} started the CLI after refusing binding"
            );
            assert!(!output.exists());
            assert_eq!(std::fs::read_to_string(&board).unwrap(), original);
            assert_eq!(response["isError"], true, "{body}");
            assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
            assert_eq!(body["error"]["editor"], "pcbnew", "{body}");
            assert_eq!(body["recovery"]["cause"], cause, "{body}");
            assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
            assert_eq!(body["recovery"]["retry_safe"], false, "{body}");
            assert_eq!(body["recovery"]["evidence"]["status"], status.as_str_name());
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("No package was exported or uploaded")
            );
            assert!(
                body["recovery"]["troubleshooting_url"]
                    .as_str()
                    .unwrap()
                    .ends_with("#jlcpcb-assembly-cannot-obtain-native-midpoint-geometry")
            );
        }
    }

    /// An expected refusal, with nothing written and no report, in the
    /// vendor's own spelling too (#1370).
    #[tokio::test]
    async fn jlcpcb_assembly_rejects_non_metric_positions_before_writing_output() {
        let dir = tempfile::tempdir().unwrap();
        let board = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb");
        let output = dir.path().join("package");
        let handler = crate::test_handler(crate::tools::ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let result = call_served(
            &handler,
            "export_manufacturing_package",
            json!({
                "board": board,
                "output_dir": output,
                "fab_house": "JLCPCB",
                "include_assembly": true,
                "position_units": "in"
            }),
        )
        .await;

        assert!(result.is_error);
        assert!(!output.exists(), "invalid request must not create output");
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "position_units", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("JLCPCB CPL coordinates must use millimetres"),
            "{body}"
        );
        assert!(reporter.captured().is_empty(), "{body}");
    }

    #[tokio::test]
    async fn jlcpcb_policy_is_rejected_when_the_export_cannot_apply_it() {
        let dir = tempfile::tempdir().unwrap();
        let board = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb");
        let output = dir.path().join("package");
        let policy = dir.path().join("policy.json");
        std::fs::write(&policy, "{}").unwrap();
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );

        let result = handle_export_manufacturing_package(
            &json!({
                "board": board,
                "output_dir": output,
                "fab_house": "generic",
                "include_assembly": true,
                "jlcpcb_cpl_corrections_path": policy
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error);
        assert!(!output.exists(), "invalid request must not create output");
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
            other => panic!("expected text result, got {other:?}"),
        };
        assert!(text.contains("requires fab_house='jlcpcb'"));
    }

    /// #1571: a missing saved board and an output_dir that is a file are
    /// expected refusals, served before kicad-cli runs or anything is written.
    #[tokio::test]
    async fn a_missing_board_or_a_file_as_output_dir_is_refused_before_export() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
            ),
        )
        .unwrap();
        let missing = dir.path().join("missing.kicad_pcb");
        let occupied = dir.path().join("occupied");
        std::fs::write(&occupied, "not a folder").unwrap();
        let output = dir.path().join("package");
        let launched = dir.path().join("cli-started");
        let cli = crate::tools::cli::test_support::write_script(
            dir.path(),
            "start-probe",
            &format!("#!/bin/sh\n: > '{}'\nexit 1\n", launched.display()),
            &format!(
                "@echo off\r\ntype nul > \"{}\"\r\nexit /b 1\r\n",
                launched.display()
            ),
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: cli.display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let result = call_served(
            &handler,
            "export_manufacturing_package",
            json!({ "board": missing, "output_dir": output, "include_assembly": false,
                    "gerber_layers": ["F.Cu"] }),
        )
        .await;
        let body = result_json(&result);
        assert!(result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(
            body["error"]["path"],
            missing.display().to_string(),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .starts_with("Board file not found: "),
            "{body}"
        );

        // A PCB-only order link builds the same package from the saved board.
        #[cfg(feature = "jlcpcb")]
        {
            let result = call_served(
                &handler,
                "generate_jlcpcb_order_link",
                json!({ "board": missing, "include_assembly": false }),
            )
            .await;
            let body = result_json(&result);
            assert!(result.is_error, "{body}");
            assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
            assert_eq!(
                body["error"]["path"],
                missing.display().to_string(),
                "{body}"
            );
        }

        let result = call_served(
            &handler,
            "export_manufacturing_package",
            json!({ "board": board, "output_dir": format!("{}/", occupied.display()),
                    "include_assembly": false }),
        )
        .await;
        let body = result_json(&result);
        assert!(result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "output_dir", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains(&format!("'{}' is a file", occupied.display())),
            "{body}"
        );

        // An existing output_dir holding a file where the Gerber folder goes.
        let holder = dir.path().join("holder");
        std::fs::create_dir(&holder).unwrap();
        let gerbers = holder.join("gerbers");
        std::fs::write(&gerbers, "not a folder").unwrap();
        let result = call_served(
            &handler,
            "export_manufacturing_package",
            json!({ "board": board, "output_dir": holder, "include_assembly": false }),
        )
        .await;
        let body = result_json(&result);
        assert!(result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "output_dir", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains(&format!("'{}' is a file", gerbers.display())),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&gerbers).unwrap(), "not a folder");
        assert_eq!(std::fs::read_dir(&holder).unwrap().count(), 1);

        assert!(reporter.captured().is_empty(), "{:?}", reporter.captured());
        assert!(!launched.exists(), "kicad-cli started before the refusal");
        assert!(!output.exists());
        assert_eq!(std::fs::read_to_string(&occupied).unwrap(), "not a folder");
    }

    /// #1571: the error names every step that failed, in the order they run,
    /// so a report's fingerprint tells one cause from another.
    #[tokio::test]
    async fn an_incomplete_assembly_package_names_each_failed_step() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("order.kicad_pcb");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
            ),
        )
        .unwrap();
        let schematic = dir.path().join("order.kicad_sch");
        std::fs::write(&schematic, SCHEMATIC).unwrap();
        // Writes the Gerbers, fails the drill export, and exits 0 without a
        // file for the positions and the BOM.
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: board_files_cli(dir.path(), false).display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let result = call_served(
            &handler,
            "export_manufacturing_package",
            json!({ "board": board, "schematic": schematic, "fab_house": "generic",
                    "output_dir": dir.path().join("package") }),
        )
        .await;
        let body = result_json(&result);
        assert!(result.is_error, "{body}");
        assert_eq!(
            body["error"],
            json!({
                "kind": "handler_error",
                "reason": "the package is incomplete (failed: drill_export, position_export, \
                           bom_export): resolve its warnings and export again"
            }),
            "{body}"
        );
        assert_eq!(body["warnings"].as_array().unwrap().len(), 3, "{body}");
        // A source that gave nothing reports "unavailable", never a
        // provenance that claims otherwise (#1571).
        assert_eq!(body["sources"]["bom"], "unavailable", "{body}");
        assert_eq!(body["sources"]["positions"], "unavailable", "{body}");
        assert_reported(&reporter, "export_manufacturing_package", &body, 1);
    }

    /// #1571: assembly without a schematic, or with an input file that is not
    /// there, is an expected refusal: nothing is exported or reported.
    #[tokio::test]
    async fn assembly_without_its_input_files_is_refused_before_export() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("live_ipc.kicad_pcb");
        std::fs::write(
            &board,
            include_str!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb"),
        )
        .unwrap();
        let missing = dir.path().join("missing");
        let output = dir.path().join("package");
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: board_files_cli(dir.path(), true).display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        // include_assembly defaults to true, and no editor is needed to tell.
        for fab_house in ["jlcpcb", "generic"] {
            let result = call_served(
                &handler,
                "export_manufacturing_package",
                json!({ "board": board, "output_dir": output, "fab_house": fab_house }),
            )
            .await;
            let body = result_json(&result);
            assert!(result.is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "schematic", "{body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("include_assembly: false"),
                "{body}"
            );
        }

        // No editor is open, so a JLCPCB refusal comes before the live board
        // is read.
        let schematic = dir.path().join("live_ipc.kicad_sch");
        std::fs::write(&schematic, SCHEMATIC).unwrap();
        for (fab_house, schematic, policy, message) in [
            ("generic", &missing, None, "Schematic file not found: "),
            ("jlcpcb", &missing, None, "Schematic file not found: "),
            (
                "jlcpcb",
                &schematic,
                Some(&missing),
                "CPL correction policy file not found: ",
            ),
        ] {
            let mut arguments = json!({ "board": board, "schematic": schematic,
                "output_dir": output, "fab_house": fab_house });
            if let Some(policy) = policy {
                arguments["jlcpcb_cpl_corrections_path"] = json!(policy);
            }
            let result = call_served(&handler, "export_manufacturing_package", arguments).await;
            let body = result_json(&result);
            assert!(result.is_error, "{body}");
            assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
            assert_eq!(
                body["error"]["path"],
                missing.display().to_string(),
                "{body}"
            );
            assert!(
                body["message"].as_str().unwrap().starts_with(message),
                "{body}"
            );
        }
        assert!(!output.exists());

        // A fabrication-only package reads no schematic, so it is not refused.
        let result = call_served(
            &handler,
            "export_manufacturing_package",
            json!({ "board": board, "schematic": missing, "output_dir": output,
                    "include_assembly": false }),
        )
        .await;
        let body = result_json(&result);
        assert_eq!(body["complete"], true, "{body}");
        assert!(reporter.captured().is_empty(), "{:?}", reporter.captured());
    }
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Distinct nets and routed items on the board, read from the parsed tree.
///
/// Both net shapes have to be handled. KiCad ≤ 9 declares each net once at top
/// level — `(net 1 "GND")` — and items refer to it by number, `(net 1)`. KiCad
/// 10 dropped the top-level table entirely and writes the name on every item,
/// `(net "GND")`. Counting names when any are present covers both without
/// double-counting a KiCad 9 net through its declaration *and* its references.
///
/// Tracks are always direct children of `(kicad_pcb …)`, so they are counted
/// there rather than by walking: `(arc …)` also appears inside `(pts …)` of a
/// zone outline, which is not routed copper.
fn count_nets_and_tracks(tree: &copperpour_sexp::SexpNode) -> (usize, usize) {
    use std::collections::HashSet;

    fn walk(
        node: &copperpour_sexp::SexpNode,
        names: &mut HashSet<String>,
        ids: &mut HashSet<String>,
    ) {
        let Some(children) = node.children() else {
            return;
        };
        if node.head() == Some("net") {
            match children.last() {
                // (net 1 "GND") and (net "GND") both end in the quoted name.
                Some(copperpour_sexp::SexpNode::Str(name)) if !name.is_empty() => {
                    names.insert(name.clone());
                }
                // (net 1) — a bare reference in a file whose table we have not
                // seen. Net 0 is the unconnected pseudo-net.
                Some(copperpour_sexp::SexpNode::Atom(id)) if id != "0" => {
                    ids.insert(id.clone());
                }
                _ => {}
            }
        }
        for child in children {
            walk(child, names, ids);
        }
    }

    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    walk(tree, &mut names, &mut ids);
    let net_count = if names.is_empty() {
        ids.len()
    } else {
        names.len()
    };

    let track_count =
        tree.find_all("segment").len() + tree.find_all("via").len() + tree.find_all("arc").len();

    (net_count, track_count)
}

/// Width and height of the board outline: the bbox of the top-level Edge.Cuts
/// graphics, read from the parsed tree by the function placement reads the
/// outline with ([`copperpour_sexp::board::board_outline_bbox`]), so
/// lines, arcs (by their real extent), rects, circles, curves and polygons all
/// count, in any layout KiCad writes. `None` when the board has no outline, or
/// when one of its edge graphics cannot be read.
///
/// Rounded to KiCad's 1 nm grid: an arc's extrema are computed in floating
/// point and land a few femtometres off, which would otherwise surface as a
/// 30.000000000004 mm board.
fn board_outline_size(tree: &copperpour_sexp::SexpNode) -> Option<(f64, f64)> {
    let to_nm = |mm: f64| (mm * 1e6).round() / 1e6;
    copperpour_sexp::board::board_outline_bbox(tree)
        .map(|(x0, y0, x1, y1)| (to_nm(x1 - x0), to_nm(y1 - y0)))
}

#[cfg(test)]
mod net_track_count_tests {
    use super::*;
    use copperpour_sexp::parser::parse_sexp;

    /// KiCad 10 (file format 20260206) writes tab indentation, puts each
    /// `(segment …)` / `(via …)` on its own multi-line form, and has **no**
    /// top-level net table — every item names its net instead. The old
    /// substring probes (`"\n  (net "`, `"(segment "`, `"(via "`) match none of
    /// that, so a fully routed board reported net_count 0 / track_count 0 and
    /// still came back READY.
    const KICAD_10_BOARD: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(segment\n\t\t(start 110 110)\n\t\t(end 120 110)\n\t\t(width 0.2)\n\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t)\n\
        \t(segment\n\t\t(start 120 110)\n\t\t(end 130 120)\n\t\t(width 0.2)\n\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t)\n\
        \t(via\n\t\t(at 130 120)\n\t\t(size 0.6)\n\t\t(drill 0.3)\n\t\t(net \"GND\")\n\t)\n\
        \t(segment\n\t\t(start 110 130)\n\t\t(end 120 130)\n\t\t(width 0.2)\n\t\t(layer \"B.Cu\")\n\t\t(net \"VCC\")\n\t)\n\
        )\n";

    /// KiCad ≤ 9: a top-level net table plus numeric references on the items.
    /// The same net must not be counted once for its declaration and again for
    /// every segment that mentions it.
    const KICAD_9_BOARD: &str = "(kicad_pcb\n\
        \t(version 20241229)\n\
        \t(net 0 \"\")\n\
        \t(net 1 \"GND\")\n\
        \t(net 2 \"VCC\")\n\
        \t(segment (start 110 110) (end 120 110) (width 0.2) (layer \"F.Cu\") (net 1))\n\
        \t(segment (start 120 110) (end 130 120) (width 0.2) (layer \"F.Cu\") (net 1))\n\
        \t(via (at 130 120) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net 1))\n\
        \t(segment (start 110 130) (end 120 130) (width 0.2) (layer \"B.Cu\") (net 2))\n\
        )\n";

    #[test]
    fn counts_a_kicad_10_board_with_no_top_level_net_table() {
        let tree = parse_sexp(KICAD_10_BOARD).unwrap();
        assert_eq!(count_nets_and_tracks(&tree), (2, 4));
    }

    #[test]
    fn counts_a_kicad_9_board_without_double_counting_declarations() {
        let tree = parse_sexp(KICAD_9_BOARD).unwrap();
        assert_eq!(count_nets_and_tracks(&tree), (2, 4));
    }

    #[test]
    fn the_unconnected_pseudo_net_does_not_count() {
        let tree = parse_sexp("(kicad_pcb\n\t(net 0 \"\")\n)\n").unwrap();
        assert_eq!(count_nets_and_tracks(&tree), (0, 0));
    }

    /// A zone outline may carry `(arc …)` inside its `(pts …)`; that is a
    /// polygon corner, not routed copper.
    #[test]
    fn zone_outline_arcs_are_not_routed_copper() {
        let board = "(kicad_pcb\n\
            \t(zone\n\t\t(net \"GND\")\n\t\t(polygon\n\t\t\t(pts\n\t\t\t\t(xy 0 0)\n\t\t\t\t(arc (start 1 0) (mid 2 1) (end 1 2))\n\t\t\t)\n\t\t)\n\t)\n\
            )\n";
        let tree = parse_sexp(board).unwrap();
        assert_eq!(count_nets_and_tracks(&tree), (1, 0));
    }

    // ─── End to end through the tool ─────────────────────────────────────────

    use copperpour_tool_api::test_support::test_ctx;

    async fn validate(board_text: &str) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, board_text).unwrap();
        let result = handle_validate_for_manufacturing(
            &json!({ "board": board.to_str().unwrap() }),
            &test_ctx(),
        )
        .await
        .unwrap();
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_routed_kicad_10_board_reports_its_nets_and_tracks() {
        let report = validate(KICAD_10_BOARD).await;
        assert_eq!(report["board_info"]["net_count"], json!(2));
        assert_eq!(report["board_info"]["track_count"], json!(4));
    }

    /// The symptom that surfaced this: an unrouted board came back READY on the
    /// routing check because both counts read zero, so the `net_count > 3 &&
    /// track_count == 0` guard could never fire.
    #[tokio::test]
    async fn an_unrouted_kicad_10_board_is_flagged_not_ready() {
        let board = "(kicad_pcb\n\
            \t(version 20260206)\n\
            \t(gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
            \t(footprint \"R:R_0402\"\n\
            \t\t(pad \"1\" smd rect (at 0 0) (size 1 1) (net \"GND\"))\n\
            \t\t(pad \"2\" smd rect (at 1 0) (size 1 1) (net \"VCC\"))\n\
            \t)\n\
            \t(footprint \"R:R_0402\"\n\
            \t\t(pad \"1\" smd rect (at 5 0) (size 1 1) (net \"SDA\"))\n\
            \t\t(pad \"2\" smd rect (at 6 0) (size 1 1) (net \"SCL\"))\n\
            \t)\n\
            )\n";
        let report = validate(board).await;
        assert_eq!(report["board_info"]["net_count"], json!(4));
        assert_eq!(report["board_info"]["track_count"], json!(0));
        assert_eq!(report["verdict"], json!("NOT READY"));
        let issues = report["issues"].as_array().unwrap();
        assert!(
            issues.iter().any(|i| i["issue"]
                .as_str()
                .unwrap_or("")
                .contains("no traces routed")),
            "{issues:?}"
        );
    }
}

#[cfg(test)]
mod readiness_evidence_tests {
    use super::*;
    use serde_json::json;

    /// No kicad-cli, so DRC cannot run — the point of these tests.
    use copperpour_tool_api::test_support::test_ctx as ctx_without_kicad_cli;

    async fn validate(board_text: &str) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, board_text).unwrap();
        let result = handle_validate_for_manufacturing(
            &json!({ "board": board.to_str().unwrap() }),
            &ctx_without_kicad_cli(),
        )
        .await
        .unwrap();
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    /// A board that passes every check this tool performs itself.
    const CLEAN_LOOKING_BOARD: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)\n\t)\n\
        \t(gr_line (start 0 0) (end 50 0) (layer \"Edge.Cuts\") (width 0.1))\n\
        \t(footprint \"R:R_0402\"\n\
        \t\t(pad \"1\" smd rect (at 5 0) (size 1 1) (net \"SDA\"))\n\
        \t)\n\
        \t(segment (start 0 0) (end 5 0) (width 0.25) (layer \"F.Cu\") (net \"SDA\"))\n\
        )\n";

    /// #247. This tool returned `READY` with zero issues on a board carrying
    /// 25 DRC errors and an unrouted item, because it never asked DRC —
    /// its only routing check fires when a board has *no* tracks at all.
    ///
    /// The test context has no kicad-cli, so DRC cannot run. Missing evidence
    /// must block the verdict: "I found nothing wrong" is not the same claim
    /// as "nothing is wrong", and only one of them justifies ordering boards.
    #[tokio::test]
    async fn readiness_needs_drc_evidence_not_just_an_absence_of_findings() {
        let report = validate(CLEAN_LOOKING_BOARD).await;

        assert_ne!(
            report["verdict"], "READY",
            "a board whose DRC was never run cannot be declared ready: {report}"
        );
        assert!(report["drc"].is_null(), "no DRC ran, so no DRC summary");
        let issues = report["issues"].as_array().unwrap();
        assert!(
            issues.iter().any(|i| i["issue"]
                .as_str()
                .unwrap_or("")
                .contains("DRC could not run")),
            "the missing evidence must be named: {issues:?}"
        );
    }

    /// #1354: KiCad 10 keeps the minimum track width in the project file and
    /// writes none into the board, so the fab comparison reads it there, and
    /// says when it could not.
    #[tokio::test]
    async fn the_project_minimum_track_width_is_compared_with_the_fab() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project_path = board.with_extension("kicad_pro");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pcb"
            ),
        )
        .unwrap();
        /// The `project_settings` source and the minimum track width issues.
        async fn checked(board: &std::path::Path) -> (serde_json::Value, Vec<serde_json::Value>) {
            let result = handle_validate_for_manufacturing(
                &json!({ "board": board.to_str().unwrap(), "fab_house": "jlcpcb" }),
                &ctx_without_kicad_cli(),
            )
            .await
            .unwrap();
            let Some(crate::mcp::protocol::ToolContent::Text { text }) = result.content.first()
            else {
                panic!("expected text content");
            };
            let report: serde_json::Value = serde_json::from_str(text).unwrap();
            let issues = report["issues"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|issue| {
                    issue["issue"]
                        .as_str()
                        .is_some_and(|text| text.contains("minimum track width"))
                })
                .cloned()
                .collect();
            (report["sources"]["project_settings"].clone(), issues)
        }

        let (source, missing) = checked(&board).await;
        assert_eq!(source, "unavailable");
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert_eq!(missing[0]["severity"], "warning");
        let text = missing[0]["issue"].as_str().unwrap();
        assert!(
            text.contains("was not compared with jlcpcb's minimum (0.100mm)")
                && text.contains("could not be read"),
            "{missing:?}"
        );

        let mut project: serde_json::Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
        ))
        .unwrap();
        std::fs::write(&project_path, project.to_string()).unwrap();
        let (source, within) = checked(&board).await;
        assert_eq!(source, "project_file");
        assert!(
            within.is_empty(),
            "KiCad's 0.2mm is within 0.100mm: {within:?}"
        );

        project["board"]["design_settings"]["rules"]["min_track_width"] = json!(0.05);
        std::fs::write(&project_path, project.to_string()).unwrap();
        let (_, below) = checked(&board).await;
        assert_eq!(below.len(), 1, "{below:?}");
        assert_eq!(below[0]["severity"], "error");
        assert_eq!(
            below[0]["issue"],
            "Configured minimum track width 0.05mm is below jlcpcb's minimum (0.100mm)"
        );

        let rules = project["board"]["design_settings"]["rules"]
            .as_object_mut()
            .unwrap();
        rules.remove("min_track_width");
        std::fs::write(&project_path, project.to_string()).unwrap();
        let (source, unset) = checked(&board).await;
        assert_eq!(source, "unavailable");
        assert_eq!(unset.len(), 1, "{unset:?}");
        assert!(
            unset[0]["issue"]
                .as_str()
                .unwrap()
                .contains("has no numeric board.design_settings.rules.min_track_width"),
            "{unset:?}"
        );
    }

    /// JLCPCB's 1 oz minimum is 0.10 mm up to two copper layers and 0.09 mm above.
    #[tokio::test]
    async fn jlcpcbs_track_minimum_follows_the_boards_copper_layers() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let mut project: serde_json::Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
        ))
        .unwrap();
        let two = include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pcb"
        );
        let four =
            include_str!("../../../copperpour-core/tests/fixtures/specctra_four_layers.kicad_pcb");
        for (content, configured, limit) in [
            (two, 0.1, None),
            (two, 0.095, Some("(0.100mm)")),
            (four, 0.09, None),
            (four, 0.085, Some("(0.090mm)")),
        ] {
            std::fs::write(&board, content).unwrap();
            project["board"]["design_settings"]["rules"]["min_track_width"] = json!(configured);
            std::fs::write(board.with_extension("kicad_pro"), project.to_string()).unwrap();
            let report = copperpour_tool_api::test_support::result_json(
                &handle_validate_for_manufacturing(
                    &json!({ "board": board }),
                    &ctx_without_kicad_cli(),
                )
                .await
                .unwrap(),
            );
            let issues: Vec<&str> = report["issues"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|item| item["issue"].as_str())
                .filter(|issue| issue.contains("minimum track width"))
                .collect();
            assert_eq!(
                issues.len(),
                usize::from(limit.is_some()),
                "{configured}: {report}"
            );
            assert!(
                limit.is_none_or(|limit| issues[0].ends_with(limit)),
                "{configured}: {report}"
            );
        }
    }

    /// #1370: `validate_for_manufacturing` matches `fab_house` in any case,
    /// names the generic profile in `summary` even when the track-width check
    /// passes, and attributes the generic 0.150mm limit to the generic profile.
    #[tokio::test]
    async fn validate_for_manufacturing_takes_the_fab_house_in_any_case_and_names_the_generic_profile()
     {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project_path = board.with_extension("kicad_pro");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pcb"
            ),
        )
        .unwrap();
        let check = |fab_house: &'static str| {
            let board = board.clone();
            async move {
                let result = handle_validate_for_manufacturing(
                    &json!({ "board": board.to_str().unwrap(), "fab_house": fab_house }),
                    &ctx_without_kicad_cli(),
                )
                .await
                .unwrap();
                let Some(crate::mcp::protocol::ToolContent::Text { text }) = result.content.first()
                else {
                    panic!("expected text content");
                };
                serde_json::from_str::<serde_json::Value>(text).unwrap()
            }
        };
        let track_issues = |report: &serde_json::Value| -> Vec<String> {
            report["issues"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|issue| {
                    issue["issue"]
                        .as_str()
                        .filter(|text| text.contains("minimum track width"))
                        .map(str::to_string)
                })
                .collect()
        };
        let expected_note = " fab_house 'Acme' uses the generic fab profile: only jlcpcb, oshpark, pcbway have profiles of their own.";

        // Without `.kicad_pro`, "JLCPCB" uses JLCPCB's 0.100mm limit with no generic note,
        // while "Acme" attributes the 0.150mm limit to the generic profile and notes it in summary.
        let jlcpcb = check("JLCPCB").await;
        assert!(
            track_issues(&jlcpcb)[0].contains("was not compared with JLCPCB's minimum (0.100mm)"),
            "{jlcpcb}"
        );
        assert!(
            !jlcpcb["summary"].as_str().unwrap().contains("generic"),
            "{jlcpcb}"
        );

        let acme_missing = check("Acme").await;
        assert!(
            track_issues(&acme_missing)[0]
                .contains("was not compared with the generic profile's minimum (0.150mm)"),
            "{acme_missing}"
        );
        assert!(
            acme_missing["summary"]
                .as_str()
                .unwrap()
                .ends_with(expected_note),
            "{acme_missing}"
        );

        // When `.kicad_pro` passes the comparison (0.2mm >= 0.150mm), `summary` still names the generic profile.
        let mut project: serde_json::Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
        ))
        .unwrap();
        std::fs::write(&project_path, project.to_string()).unwrap();
        let acme_within = check("Acme").await;
        assert!(
            track_issues(&acme_within).is_empty(),
            "0.2mm is within 0.150mm: {acme_within}"
        );
        assert!(
            acme_within["summary"]
                .as_str()
                .unwrap()
                .ends_with(expected_note),
            "{acme_within}"
        );

        // Below 0.150mm, the error names the generic profile's minimum, not Acme's.
        project["board"]["design_settings"]["rules"]["min_track_width"] = json!(0.1);
        std::fs::write(&project_path, project.to_string()).unwrap();
        let acme_below = check("Acme").await;
        assert_eq!(
            track_issues(&acme_below),
            [
                "Configured minimum track width 0.1mm is below the generic profile's minimum (0.150mm)"
            ],
            "{acme_below}"
        );
        assert!(
            acme_below["summary"]
                .as_str()
                .unwrap()
                .ends_with(expected_note),
            "{acme_below}"
        );
    }
}

#[cfg(test)]
mod bounded_issue_tests {
    //! #69: the verdict first, the first `limit` issues listed, every issue
    //! counted, and `output` for the whole response.

    use super::*;
    use crate::mcp::handler::McpHandler;
    use serde_json::{Value, json};

    /// A board and a stand-in kicad-cli whose DRC report has `errors` errors
    /// and no `schematic_parity`, and no project file: two issues more say
    /// the parity check and the minimum track width comparison did not run.
    struct Served {
        dir: tempfile::TempDir,
        board: PathBuf,
        handler: McpHandler,
    }

    const ERRORS: usize = 60;

    impl Served {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::write(
                &board,
                include_str!(
                    "../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
                ),
            )
            .unwrap();
            let row = |n: usize| json!({"severity": "error", "type": "clearance", "description": format!("clearance {n}"), "items": []});
            let fixture_report = dir.path().join("fixture-report.json");
            std::fs::write(
                &fixture_report,
                json!({ "violations": (0..ERRORS).map(row).collect::<Vec<_>>(), "unconnected_items": [] })
                    .to_string(),
            )
            .unwrap();
            let fixture_path = fixture_report.display();
            let cli = cli::test_support::write_script(
                dir.path(),
                "drc-fixture",
                &format!(
                    "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; done\n\
                     cp '{fixture_path}' \"$out\"\nexit 0\n"
                ),
                &format!(
                    "@echo off\r\nset prev=\r\n:loop\r\nif \"%~1\"==\"\" goto done\r\nif \"%prev%\"==\"--output\" set out=%~1\r\nset prev=%~1\r\nshift\r\ngoto loop\r\n:done\r\ncopy /y \"{fixture_path}\" \"%out%\" >nul\r\nexit /b 0\r\n"
                ),
            );
            let handler = crate::test_handler(crate::tools::ServerConfig {
                kicad_cli: cli.display().to_string(),
                eager_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            Self {
                dir,
                board,
                handler,
            }
        }

        /// The response text and whether it is an error.
        async fn call(&self, extra: Value) -> (bool, String) {
            let mut args = json!({ "board": self.board });
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let result = self
                .handler
                .handle_message(json!({"jsonrpc": "2.0", "id": 69, "method": "tools/call",
                    "params": {"name": "validate_for_manufacturing", "arguments": args}}))
                .await
                .unwrap()
                .result
                .unwrap();
            (
                result["isError"] == true,
                result["content"][0]["text"].as_str().unwrap().to_string(),
            )
        }
    }

    #[tokio::test]
    async fn issues_past_the_limit_are_counted_and_the_verdict_comes_first() {
        let served = Served::new().await;
        let (is_error, text) = served.call(json!({ "limit": 5 })).await;
        assert!(!is_error, "{text}");
        assert!(
            text.starts_with(r#"{"verdict":"NOT READY","summary":"NOT READY: 62 issues found."#),
            "{text}"
        );
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["issues_count"], ERRORS + 2);
        assert_eq!(body["issues_shown"], 5);
        assert_eq!(body["issues_truncated"], true);
        let issues = body["issues"].as_array().unwrap();
        assert_eq!(issues.len(), 5);
        // The checks that did not run lead; the DRC's errors follow them.
        assert!(
            issues[0]["issue"]
                .as_str()
                .unwrap()
                .contains("minimum track width was not compared"),
            "{issues:#?}"
        );
        assert!(
            issues[1]["issue"]
                .as_str()
                .unwrap()
                .contains("did not report DRC 'schematic_parity'"),
            "{issues:#?}"
        );
        assert_eq!(issues[2]["issue"], "DRC [clearance]: clearance 0");
        assert_eq!(body["drc"]["errors"], ERRORS);
    }

    #[tokio::test]
    async fn fifty_issues_are_listed_when_no_limit_is_named() {
        let served = Served::new().await;
        let (_, text) = served.call(json!({})).await;
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["issues_shown"], 50, "{body:#}");
        assert_eq!(body["issues"].as_array().unwrap().len(), 50);
        assert_eq!(body["issues_count"], ERRORS + 2);
    }

    #[tokio::test]
    async fn the_output_file_holds_every_issue() {
        let served = Served::new().await;
        let output = served.dir.path().join("reports").join("validate.json");
        let (is_error, text) = served.call(json!({ "limit": 0, "output": output })).await;
        assert!(!is_error, "{text}");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["issues"], json!([]));
        assert_eq!(body["issues_count"], ERRORS + 2);

        let written = std::fs::read_to_string(&output).unwrap();
        assert!(
            written.starts_with("{\n  \"verdict\": \"NOT READY\""),
            "{written}"
        );
        let written: Value = serde_json::from_str(&written).unwrap();
        assert_eq!(written["issues"].as_array().unwrap().len(), ERRORS + 2);
        assert_eq!(written["issues_shown"], ERRORS + 2);
        assert_eq!(written["issues_truncated"], false);
        assert_eq!(written["verdict"], body["verdict"]);
    }

    /// Refused before DRC runs, as `run_drc` refuses its report path: an
    /// existing `<board>.drc.json` is untouched.
    #[tokio::test]
    async fn an_output_over_the_board_a_directory_or_a_file_is_refused_first() {
        let served = Served::new().await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&served.handler);
        let inputs =
            ["kicad_pro", "kicad_dru", "kicad_sch"].map(|ext| served.board.with_extension(ext));
        for input in &inputs {
            std::fs::write(input, b"source sentinel").unwrap();
        }
        let before = std::fs::read(&served.board).unwrap();
        std::fs::write(served.board.with_extension("drc.json"), b"OLD-REPORT").unwrap();
        for output in inputs.clone().into_iter().chain([
            served.board.clone(),
            served.dir.path().to_path_buf(),
            served.board.join("validate.json"),
        ]) {
            let (is_error, text) = served.call(json!({ "output": output })).await;
            assert!(is_error, "{}: {text}", output.display());
            let refused: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
            assert_eq!(refused["error"]["field"], "output", "{refused:#}");
            let reason = refused["error"]["reason"].as_str().unwrap();
            assert!(
                reason.starts_with("destination overlaps the board"),
                "{reason}"
            );
        }
        assert_eq!(
            std::fs::read(served.board.with_extension("drc.json")).unwrap(),
            b"OLD-REPORT"
        );
        assert_eq!(std::fs::read(&served.board).unwrap(), before);
        for input in &inputs {
            assert_eq!(std::fs::read(input).unwrap(), b"source sentinel");
        }
        assert!(reporter.captured().is_empty());
    }

    #[tokio::test]
    async fn a_negative_or_fractional_limit_or_an_empty_output_is_refused() {
        let served = Served::new().await;
        for (field, extra) in [
            ("limit", json!({ "limit": -1 })),
            ("limit", json!({ "limit": 1.5 })),
            ("output", json!({ "output": "" })),
        ] {
            let (is_error, text) = served.call(extra).await;
            assert!(is_error, "{text}");
            let refused: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
            assert_eq!(refused["error"]["field"], field, "{refused:#}");
        }
        // The handler refuses a malformed limit without the schema too.
        let direct = handle_validate_for_manufacturing(
            &json!({ "board": served.board, "limit": 1.5 }),
            &ToolContext::<crate::tools::Standalone>::new(
                crate::tools::ServerConfig::default(),
                std::sync::Arc::new(crate::router::ToolRouter::empty()),
            ),
        )
        .await
        .unwrap();
        assert!(direct.is_error);
        let refused: Value = match direct.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        };
        assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
        assert_eq!(refused["error"]["field"], "limit", "{refused:#}");
        assert!(served.dir.path().join("fixture-report.json").exists());
    }

    /// A destination the check passes but the write cannot take, as on a
    /// full disk: the call fails, saying where, and changed nothing.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_output_that_cannot_be_written_fails_the_call() {
        let served = Served::new().await;
        // The path resolves at the check, but the writer's sibling scratch
        // file takes a name longer than the filesystem allows.
        let output = served.dir.path().join("x".repeat(250));
        let (is_error, text) = served.call(json!({ "output": output })).await;
        assert!(is_error, "{text}");
        let refused: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(refused["error"]["kind"], "handler_error", "{refused:#}");
        let reason = refused["error"]["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("the full response was not written"),
            "{reason}"
        );
        assert!(reason.contains(output.to_str().unwrap()), "{reason}");
    }

    /// A destination that cannot be inspected is an unexpected failure,
    /// reported with its cause and captured, not a refusal of the argument.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_output_that_cannot_be_inspected_remains_reportable() {
        let served = Served::new().await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&served.handler);
        // A link to itself cannot be resolved.
        let parent = served.dir.path().join("loop");
        std::os::unix::fs::symlink(&parent, &parent).unwrap();
        let output = parent.join("validate.json");
        let error = output.canonicalize().unwrap_err();
        let (is_error, text) = served.call(json!({ "output": output })).await;
        assert!(is_error, "{text}");
        let failed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(failed["error"]["kind"], "handler_error", "{failed:#}");
        let reason = failed["error"]["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("could not resolve report destination"),
            "{reason}"
        );
        assert!(reason.contains(&error.to_string()), "{reason}");
        assert_eq!(reporter.captured().len(), 1);
    }
}

#[cfg(test)]
mod copper_layer_count_tests {
    //! Issue #461: `estimate_cost` and `validate_for_manufacturing` counted
    //! copper layers by finding the substring `signal)` in the file text, so a
    //! board whose inner layers are `power`/`mixed`/`jumper` planes was quoted
    //! as a two-layer board while `get_board_info` on the same file said six.
    //!
    //! The fixture is pcbnew's own serialization of a six-layer board with two
    //! `power` planes and one `mixed` layer — provenance in
    //! `tests/fixtures/six_layer_power_planes_kicad10.README.md`. The old
    //! substring count reads it as 3.

    use super::*;
    use serde_json::json;

    const SIX_LAYER: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"
    );

    /// Two copper layers, both `signal` — the control the old scan got right.
    const TWO_LAYER: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)\n\t)\n\
        \t(gr_line (start 0 0) (end 50 0) (layer \"Edge.Cuts\") (width 0.1))\n\
        )\n";

    use copperpour_tool_api::test_support::test_ctx as ctx;

    fn text_of(result: CallToolResult) -> serde_json::Value {
        copperpour_tool_api::test_support::result_json(&result)
    }

    pub(super) async fn estimate(board_text: &str, extra: serde_json::Value) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, board_text).unwrap();
        let mut args =
            json!({ "board": board.to_str().unwrap(), "fab_house": "jlcpcb", "quantity": 5 });
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        text_of(handle_estimate_cost(&args, &ctx()).await.unwrap())
    }

    async fn validate(board_text: &str) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, board_text).unwrap();
        text_of(
            handle_validate_for_manufacturing(&json!({ "board": board.to_str().unwrap() }), &ctx())
                .await
                .unwrap(),
        )
    }

    /// The fixture really does defeat the substring scan; if a future KiCad
    /// resave changed that, this test would be proving nothing.
    #[test]
    fn the_fixture_defeats_a_substring_count() {
        let substring =
            SIX_LAYER.matches("signal)").count() + SIX_LAYER.matches("signal \"").count();
        assert_eq!(substring, 3, "fixture must carry non-signal copper");
        let tree = copperpour_sexp::parser::parse_sexp(SIX_LAYER).unwrap();
        assert_eq!(copperpour_sexp::layers::copper_layer_count(&tree), 6);
    }

    /// The reported case: a six-layer board priced as a six-layer board, with
    /// the quote's count and the board's count agreeing and no warning.
    #[tokio::test]
    async fn estimate_cost_prices_the_boards_declared_copper_count() {
        let report = estimate(SIX_LAYER, json!({})).await;
        assert_eq!(report["board"]["copper_layers"], 6, "{report}");
        assert_eq!(report["board"]["board_copper_layers"], 6);
        assert_eq!(
            report["cost_estimate"]["pcb_fabrication"], "$15.00",
            "JLCPCB six-layer price at quantity 5, not the two-layer $2.00: {report}"
        );
        assert_eq!(report["warnings"], json!([]));

        let control = estimate(TWO_LAYER, json!({})).await;
        assert_eq!(control["board"]["copper_layers"], 2);
        assert_eq!(control["cost_estimate"]["pcb_fabrication"], "$2.00");
    }

    /// A caller may quote at a different count, but the response must say the
    /// board disagrees rather than present the request as the board's fact.
    #[tokio::test]
    async fn estimate_cost_reports_a_layer_override_against_the_board() {
        let report = estimate(SIX_LAYER, json!({ "layers": 2 })).await;
        assert_eq!(report["board"]["copper_layers"], 2, "priced as asked");
        assert_eq!(
            report["board"]["board_copper_layers"], 6,
            "but the board says six"
        );
        assert_eq!(report["cost_estimate"]["pcb_fabrication"], "$2.00");
        let warnings = report["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{report}");
        let text = warnings[0].as_str().unwrap();
        assert!(
            text.contains("quoted at 2") && text.contains("declares 6"),
            "{text}"
        );

        // Asking for the count the board already has is not a discrepancy.
        let agree = estimate(SIX_LAYER, json!({ "layers": 6 })).await;
        assert_eq!(agree["warnings"], json!([]));
    }

    /// No `(layers …)` table: zero and a warning, never an invented two.
    #[tokio::test]
    async fn estimate_cost_does_not_invent_two_layers_for_a_board_without_a_table() {
        let report = estimate(
            "(kicad_pcb (version 20260206) (generator \"pcbnew\"))",
            json!({}),
        )
        .await;
        assert_eq!(report["board"]["copper_layers"], 0);
        assert_eq!(report["board"]["board_copper_layers"], 0);
        assert!(
            report["warnings"][0]
                .as_str()
                .unwrap()
                .contains("no copper layers"),
            "{report}"
        );
    }

    /// #1370: "JLCPCB" is priced as JLCPCB, and a fab house without a profile
    /// of its own is told that it got the generic one.
    #[tokio::test]
    async fn estimate_cost_takes_the_fab_house_in_any_case_and_names_the_generic_profile() {
        let notes = |report: &serde_json::Value, word: &str| -> Vec<String> {
            report["notes"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|note| note.as_str().filter(|note| note.contains(word)))
                .map(str::to_string)
                .collect()
        };
        let jlcpcb = estimate(TWO_LAYER, json!({ "fab_house": "JLCPCB" })).await;
        assert_eq!(jlcpcb["cost_estimate"]["pcb_fabrication"], "$2.00");
        assert_eq!(notes(&jlcpcb, "generic"), Vec::<String>::new(), "{jlcpcb}");
        assert_eq!(
            notes(&jlcpcb, "PCB and assembly"),
            ["JLCPCB's PCB and assembly prices here are rough figures with no cited source"],
            "{jlcpcb}"
        );

        let pcbway = estimate(TWO_LAYER, json!({ "fab_house": "PCBWay" })).await;
        assert_eq!(pcbway["cost_estimate"]["pcb_fabrication"], "$5.00");
        assert_eq!(notes(&pcbway, "generic"), Vec::<String>::new(), "{pcbway}");
        assert_eq!(
            notes(&pcbway, "PCB and assembly"),
            ["PCBWAY's PCB and assembly prices here are rough figures with no cited source"],
            "{pcbway}"
        );
        assert_eq!(notes(&pcbway, "rough averages").len(), 1, "{pcbway}");

        let oshpark = estimate(TWO_LAYER, json!({ "fab_house": "OSHPark" })).await;
        assert_eq!(oshpark["cost_estimate"]["pcb_fabrication"], "$20.00");
        assert_eq!(oshpark["cost_estimate"]["components_estimate"], "$0.00");
        assert_eq!(
            notes(&oshpark, "bare boards"),
            [
                "OSHPARK has no price model of its own: this estimate prices bare boards only, at rough generic figures with no cited source"
            ],
            "{oshpark}"
        );
        assert_eq!(
            notes(&oshpark, "PCB and assembly"),
            Vec::<String>::new(),
            "{oshpark}"
        );
        assert_eq!(
            notes(&oshpark, "uses the generic fab profile"),
            Vec::<String>::new(),
            "{oshpark}"
        );
        assert_eq!(
            notes(&oshpark, "rough averages"),
            Vec::<String>::new(),
            "{oshpark}"
        );

        let other = estimate(TWO_LAYER, json!({ "fab_house": "Acme" })).await;
        assert_eq!(other["cost_estimate"]["pcb_fabrication"], "$20.00");
        assert_eq!(
            notes(&other, "generic"),
            [
                "fab_house 'Acme' uses the generic fab profile: only jlcpcb, oshpark, pcbway have profiles of their own. It prices bare boards only, at rough figures with no cited source"
            ],
            "{other}"
        );
        // The generic prices include no parts, so none is priced at an average.
        assert_eq!(other["cost_estimate"]["components_estimate"], "$0.00");
        assert_eq!(
            notes(&other, "rough averages"),
            Vec::<String>::new(),
            "{other}"
        );
    }

    #[tokio::test]
    async fn validate_for_manufacturing_counts_copper_structurally() {
        let report = validate(SIX_LAYER).await;
        assert_eq!(report["board_info"]["copper_layers"], 6, "{report}");
        assert!(
            report["summary"]
                .as_str()
                .unwrap()
                .contains("6 copper layers")
        );

        let control = validate(TWO_LAYER).await;
        assert_eq!(control["board_info"]["copper_layers"], 2);
    }
}

#[cfg(test)]
mod estimate_cost_catalog_tests {
    //! Issue #92: `estimate_cost` priced every part at a flat average, added no
    //! fee for Extended parts, and pointed to a `generate_bom` that does not
    //! exist.

    use super::*;
    use serde_json::json;
    use std::path::Path;

    /// Three resistors on one Basic part (R3 saved the KiCad 7 way), an
    /// Extended MCU, a part the catalog lacks, an Extended part with no price,
    /// a part without an LCSC field, two footprints the BOM leaves out, and a
    /// resistor whose price the feed rounds to $0.000 (R4).
    const BOARD: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)\n\t)\n\
        \t(footprint \"R_0402\" (layer \"F.Cu\") (attr smd) (property \"Reference\" \"R1\" (at 0 0 0)) (property \"LCSC\" \"C25744\" (at 0 0 0)))\n\
        \t(footprint \"R_0402\" (layer \"F.Cu\") (attr smd) (property \"Reference\" \"R2\" (at 0 0 0)) (property \"LCSC\" \"C25744\" (at 0 0 0)))\n\
        \t(footprint \"QFN\" (layer \"F.Cu\") (attr smd) (property \"Reference\" \"U1\" (at 0 0 0)) (property \"LCSC\" \"C8734\" (at 0 0 0)))\n\
        \t(footprint \"QFN\" (layer \"F.Cu\") (attr smd) (property \"Reference\" \"U2\" (at 0 0 0)) (property \"LCSC\" \"C99999999\" (at 0 0 0)))\n\
        \t(footprint \"Conn\" (layer \"F.Cu\") (attr smd) (property \"Reference\" \"J1\" (at 0 0 0)) (property \"LCSC\" \"C1111\" (at 0 0 0)))\n\
        \t(footprint \"C_0402\" (layer \"F.Cu\") (attr smd) (property \"Reference\" \"C1\" (at 0 0 0)) (property \"LCSC\" \"\" (at 0 0 0)))\n\
        \t(footprint \"MountingHole\" (layer \"F.Cu\") (attr exclude_from_pos_files exclude_from_bom) (property \"Reference\" \"H1\" (at 0 0 0)))\n\
        \t(footprint \"LED\" (layer \"F.Cu\") (attr smd dnp) (property \"Reference\" \"D1\" (at 0 0 0)) (property \"LCSC\" \"C25744\" (at 0 0 0)))\n\
        \t(footprint \"R_0402\" (layer \"F.Cu\") (attr smd) (fp_text reference \"R3\" (at 0 0)) (property \"LCSC\" \"C25744\"))\n\
        \t(footprint \"R_0402\" (layer \"F.Cu\") (attr smd) (property \"Reference\" \"R4\" (at 0 0 0)) (property \"LCSC\" \"C1119\" (at 0 0 0)))\n\
        )\n";

    /// A current catalog, with price breaks as the feed writes them: rounded
    /// to 3 decimals, breaks below $0.01 dropped, the last one open
    /// (kicad-jlcpcb-tools `common/translate.py`). C25744's order of 15 falls
    /// in its second break. C8734 has one break, from 10 up, as some parts
    /// have. C1119's price rounds to $0.000, as 671 parts' do in the
    /// 2026-11-04 feed. C1111 has no price: NULL here, and 0 in a catalog
    /// from before #63.
    #[cfg(feature = "jlcpcb")]
    fn seed_catalog(dir: &Path) -> PathBuf {
        seed(dir, true)
    }

    /// A catalog from before #63: no `Price_Breaks` column, user_version 1.
    #[cfg(feature = "jlcpcb")]
    fn seed_old_catalog(dir: &Path) -> PathBuf {
        seed(dir, false)
    }

    #[cfg(feature = "jlcpcb")]
    fn seed(dir: &Path, with_price_breaks: bool) -> PathBuf {
        let db_path = dir.join("jlcpcb.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE components (LCSC TEXT, MFR_Part TEXT, Package TEXT, Manufacturer TEXT, \
             Library_Type TEXT, Description TEXT, Datasheet TEXT, Price REAL, Stock INTEGER, Category TEXT);",
        )
        .unwrap();
        if with_price_breaks {
            conn.execute_batch(
                "ALTER TABLE components ADD COLUMN Price_Breaks TEXT; PRAGMA user_version = 2;",
            )
            .unwrap();
        }
        for (lcsc, library_type, price, breaks) in [
            (
                "C25744",
                "Basic",
                Some(0.014),
                Some("1-9:0.014,10-99:0.012,100-:0.010"),
            ),
            ("C8734", "Extended", Some(5.62), Some("10-:5.620")),
            ("C1119", "Basic", Some(0.0), Some("1-:0.000")),
            (
                "C1111",
                "Extended",
                (!with_price_breaks).then_some(0.0),
                None,
            ),
        ] {
            conn.execute(
                "INSERT INTO components (LCSC, MFR_Part, Package, Manufacturer, Library_Type, \
                 Description, Datasheet, Price, Stock, Category) \
                 VALUES (?1, 'MPN', 'PKG', 'MFR', ?2, 'part', '', ?3, 100, 'cat')",
                rusqlite::params![lcsc, library_type, price],
            )
            .unwrap();
            if with_price_breaks {
                conn.execute(
                    "UPDATE components SET Price_Breaks = ?2 WHERE LCSC = ?1",
                    rusqlite::params![lcsc, breaks],
                )
                .unwrap();
            }
        }
        db_path
    }

    /// The `priced_from_catalog` entry for `lcsc`.
    #[cfg(feature = "jlcpcb")]
    fn priced<'a>(report: &'a serde_json::Value, lcsc: &str) -> &'a serde_json::Value {
        report["components"]["priced_from_catalog"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["lcsc"] == lcsc)
            .unwrap_or_else(|| panic!("{lcsc} not priced: {report}"))
    }

    /// `estimate_cost` takes no `db_path` argument: a caller points it at a
    /// catalog through the `jlcpcb_db_path` setting, as these tests do.
    fn config(db_path: &Path) -> crate::tools::ServerConfig {
        crate::tools::ServerConfig {
            jlcpcb_db_path: Some(db_path.to_path_buf()),
            eager_toolsets: true,
            ..Default::default()
        }
    }

    fn write_board(dir: &Path) -> PathBuf {
        let board = dir.join("board.kicad_pcb");
        std::fs::write(&board, BOARD).unwrap();
        board
    }

    async fn estimate(fab_house: &str, db_path: &Path) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({
            "board": write_board(dir.path()).to_str().unwrap(),
            "fab_house": fab_house,
            "quantity": 5
        });
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            config(db_path),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        match handle_estimate_cost(&args, &ctx)
            .await
            .unwrap()
            .content
            .first()
        {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    /// Parts with catalog prices are priced from them, the rest at the
    /// average, and each unique Extended part adds its fee once.
    #[tokio::test]
    #[cfg(feature = "jlcpcb")]
    async fn jlcpcb_prices_parts_from_the_catalog_and_adds_extended_fees() {
        let dir = tempfile::tempdir().unwrap();
        let report = estimate("jlcpcb", &seed_catalog(dir.path())).await;
        let components = &report["components"];
        assert_eq!(components["catalog"]["read"], true, "{report}");
        assert_eq!(components["catalog"]["price_breaks"], true, "{report}");

        let priced: Vec<serde_json::Value> = components["priced_from_catalog"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| {
                json!([
                    part["lcsc"],
                    part["references"],
                    part["order_quantity"],
                    part["unit_price"],
                    part["price_break"]
                ])
            })
            .collect();
        // Three per board for 5 boards is 15, in C25744's 10-99 break. C1119
        // is priced at $0, and C8734's order of 5 is below its minimum of 10.
        assert_eq!(
            priced,
            [
                json!(["C1119", ["R4"], 5, 0.0, "1-:0.000"]),
                json!(["C25744", ["R1", "R2", "R3"], 15, 0.012, "10-99:0.012"]),
                json!(["C8734", ["U1"], 5, 5.62, "10-:5.620"])
            ]
        );
        let flags: Vec<serde_json::Value> = components["priced_from_catalog"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| {
                json!([
                    part["lcsc"],
                    part["below_minimum_order"],
                    part.get("note").is_some()
                ])
            })
            .collect();
        assert_eq!(
            flags,
            [
                json!(["C1119", null, true]),
                json!(["C25744", null, false]),
                json!(["C8734", 10, false])
            ]
        );

        let estimated: Vec<(serde_json::Value, &str)> = components["estimated"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| (part["references"].clone(), part["reason"].as_str().unwrap()))
            .collect();
        assert_eq!(
            estimated,
            [
                (json!(["C1"]), "no LCSC field"),
                (json!(["J1"]), "the catalog has no price"),
                (json!(["U2"]), "not in the catalog"),
            ]
        );
        assert_eq!(components["excluded_from_bom"], json!(["H1", "D1"]));
        // U1 and J1 are Extended; J1's unknown price does not waive its fee.
        assert_eq!(components["extended_unique_parts"], 2);

        // Per board: 3 x 0.012 + 5.62 + 3 x 0.05 = 5.806, for 5 boards.
        let cost = &report["cost_estimate"];
        assert_eq!(cost["components_estimate"], "$29.03", "{report}");
        assert_eq!(cost["extended_parts_fee"], "$6.14");
        // Setup plus the eight parts the BOM lists, not H1 or D1:
        // 8 + 8 x 0.003 x 5.
        assert_eq!(cost["smt_assembly"], "$8.12", "{report}");
        // No price model cites a source yet, so the estimate says so (#209).
        assert_eq!(cost["approximate"], true);
        assert!(
            report["notes"].to_string().contains(
                "JLCPCB's PCB and assembly prices here are rough figures with no cited source"
            ),
            "{report}"
        );
        let notes = report["notes"].to_string();
        assert!(notes.contains("search_jlcpcb_parts"), "{notes}");
        assert!(!notes.contains("generate_bom"), "{notes}");
    }

    /// Without a catalog every part is at the average, and the response says
    /// why, rather than presenting averages as prices.
    #[tokio::test]
    async fn jlcpcb_without_a_catalog_reports_every_part_as_estimated() {
        let dir = tempfile::tempdir().unwrap();
        let report = estimate("jlcpcb", &dir.path().join("missing.db")).await;
        let components = &report["components"];
        assert_eq!(components["catalog"]["read"], false, "{report}");
        let reason = components["catalog"]["reason"].as_str().unwrap();
        #[cfg(feature = "jlcpcb")]
        assert!(reason.contains("download_jlcpcb_database"), "{reason}");
        // A build without the catalog prices the same way, and says why (#210).
        // Its notes name no catalog tool, and no vendor URL.
        #[cfg(not(feature = "jlcpcb"))]
        {
            assert_eq!(reason, crate::sourcing::NOT_IN_THIS_BUILD);
            let notes = report["notes"].to_string();
            assert!(notes.contains("no JLCPCB parts catalog"), "{notes}");
            assert!(!notes.contains("search_jlcpcb_parts"), "{notes}");
            assert!(!notes.contains("jlcpcb.com"), "{notes}");
        }
        assert_eq!(components["priced_from_catalog"], json!([]));
        let estimated = components["estimated"].as_array().unwrap();
        assert!(
            estimated[1..]
                .iter()
                .all(|part| part["reason"] == "catalog not read")
        );
        // Eight parts the BOM lists, at 0.05, for 5 boards; no Extended fee.
        assert_eq!(report["cost_estimate"]["components_estimate"], "$2.00");
        assert_eq!(report["cost_estimate"]["extended_parts_fee"], "$0.00");
    }

    /// A catalog from before #63 has no price breaks: parts are at their
    /// first break's price, and the response says so.
    #[tokio::test]
    #[cfg(feature = "jlcpcb")]
    async fn an_old_catalog_prices_at_the_first_break_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let report = estimate("jlcpcb", &seed_old_catalog(dir.path())).await;
        let catalog = &report["components"]["catalog"];
        assert_eq!(catalog["read"], true, "{report}");
        assert_eq!(catalog["price_breaks"], false);
        assert!(
            catalog["reason"]
                .as_str()
                .unwrap()
                .contains("download_jlcpcb_database")
        );
        let resistor = priced(&report, "C25744");
        assert_eq!(resistor["unit_price"], 0.014, "{report}");
        assert_eq!(resistor["price_break"], json!(null));
        // Before #63 a 0 meant unknown, so C1119 and C1111 are at the average.
        let estimated: Vec<&serde_json::Value> = report["components"]["estimated"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| &part["lcsc"])
            .collect();
        assert_eq!(
            estimated,
            [
                &json!(null),
                &json!("C1111"),
                &json!("C1119"),
                &json!("C99999999")
            ]
        );
        // Per board: 3 x 0.014 + 5.62 + 4 x 0.05 = 5.862, for 5 boards.
        assert_eq!(report["cost_estimate"]["components_estimate"], "$29.31");
    }

    /// Through served dispatch, with the catalog from the setting: the
    /// schema accepts the call, and a part is priced at its quantity break.
    #[tokio::test]
    #[cfg(feature = "jlcpcb")]
    async fn served_estimate_prices_at_the_quantity_break() {
        let dir = tempfile::tempdir().unwrap();
        let handler = crate::test_handler(config(&seed_catalog(dir.path())))
            .await
            .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "estimate_cost",
                    "arguments": {
                        "board": write_board(dir.path()).to_str().unwrap(),
                        "quantity": 40
                    }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result: CallToolResult =
            serde_json::from_value(response.result.expect("a result")).unwrap();
        assert!(!result.is_error, "{result:?}");
        let body: serde_json::Value = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        };
        // Three per board for 40 boards is 120, in the open 100- break.
        let resistor = priced(&body, "C25744");
        assert_eq!(resistor["order_quantity"], 120, "{body}");
        assert_eq!(resistor["unit_price"], 0.01);
        assert_eq!(resistor["price_break"], "100-:0.010");
    }

    /// A quantity so large that count x boards overflows saturates instead
    /// of panicking or wrapping to a small order.
    #[tokio::test]
    #[cfg(feature = "jlcpcb")]
    async fn a_huge_quantity_saturates_the_order_quantity() {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({
            "board": write_board(dir.path()).to_str().unwrap(),
            "quantity": u64::MAX
        });
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            config(&seed_catalog(dir.path())),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = handle_estimate_cost(&args, &ctx).await.unwrap();
        let body: serde_json::Value = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        };
        let resistor = priced(&body, "C25744");
        assert_eq!(resistor["order_quantity"], u64::MAX, "{body}");
        assert_eq!(resistor["price_break"], "100-:0.010");
    }

    /// PCBWay keeps its per-part average and does not read the catalog.
    #[tokio::test]
    #[cfg(feature = "jlcpcb")]
    async fn pcbway_keeps_its_average() {
        let dir = tempfile::tempdir().unwrap();
        let report = estimate("pcbway", &seed_catalog(dir.path())).await;
        // The eight parts the BOM lists at 0.08, for 5 boards. H1 and D1 are
        // neither bought nor placed.
        assert_eq!(report["cost_estimate"]["components_estimate"], "$3.20");
        // 8 x 0.005 x 5, not ten footprints' $0.25.
        assert_eq!(report["cost_estimate"]["smt_assembly"], "$0.20");
        assert_eq!(report["cost_estimate"]["extended_parts_fee"], "$0.00");
        assert_eq!(report["components"]["priced_from_catalog"], json!([]));
        assert!(report["components"].get("catalog").is_none());
    }
}

#[cfg(test)]
mod board_outline_size_tests {
    //! `estimate_cost` reported every board KiCad 10 saved as 0 x 0 mm. It
    //! text-scanned `(gr_line` blocks, cut each at its first `)\n`, and only
    //! then looked for `Edge.Cuts`; KiCad writes one field per line, so the
    //! cut ends at `(start …)` and the layer is never inside it. Arcs, rects,
    //! circles and polygons were not read at all.
    //!
    //! The fixture is pcbnew 10.0.6's own save of a 100 mm x 50 mm outline
    //! with 3 mm rounded corners (four `gr_line`, four `gr_arc`) — provenance
    //! in `tests/fixtures/board_outline_kicad10.README.md`.

    use super::copper_layer_count_tests::estimate;
    use serde_json::json;

    const ROUNDED_KICAD_10: &str =
        include_str!("../../../copperpour-core/tests/fixtures/board_outline_kicad10.kicad_pcb");

    /// A hand-written board with each item on one line, a 50 mm x 40 mm
    /// rectangle of four `gr_line`s: the case the text scan already got right.
    const SINGLE_LINE: &str =
        include_str!("../../../copperpour-core/tests/fixtures/test.kicad_pcb");

    /// pcbnew 9's own save, the board the IPC tests drive.
    const RECT_KICAD_9: &str =
        include_str!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb");

    /// pcbnew 10's own save — `copperpour-sexp/tests/fixtures/gr_poly_outline.README.md`.
    const POLY_KICAD_10: &str =
        include_str!("../../../copperpour-sexp/tests/fixtures/gr_poly_outline.kicad_pcb");

    const OUTLINE_WARNING: &str = "no complete board outline";

    /// A KiCad-10-layout board around `graphics`, with a two-layer table.
    fn board(graphics: &str) -> String {
        format!(
            "(kicad_pcb\n\
             \t(version 20260206)\n\
             \t(generator \"pcbnew\")\n\
             \t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)\n\t\t(25 \"Edge.Cuts\" user)\n\t)\n\
             {graphics}\
             )\n"
        )
    }

    fn size(report: &serde_json::Value) -> (f64, f64) {
        let board = &report["board"];
        (
            board["width_mm"].as_f64().unwrap(),
            board["height_mm"].as_f64().unwrap(),
        )
    }

    fn assert_size(report: &serde_json::Value, expected: (f64, f64)) {
        let (w, h) = size(report);
        assert!(
            (w - expected.0).abs() < 1e-6 && (h - expected.1).abs() < 1e-6,
            "expected {expected:?}, got ({w}, {h}): {report}"
        );
    }

    fn warns_of_missing_outline(report: &serde_json::Value) -> bool {
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains(OUTLINE_WARNING))
    }

    /// The fixture really is in the layout that defeated the text scan: its
    /// first `gr_line`, cut at the first `)\n`, does not name its layer. If a
    /// future resave changed that, the fixture test would prove nothing.
    #[test]
    fn the_fixture_hides_the_layer_from_a_line_cut() {
        let at = ROUNDED_KICAD_10.find("(gr_line").unwrap();
        let cut = ROUNDED_KICAD_10[at..].find(")\n").unwrap() + at;
        let block = &ROUNDED_KICAD_10[at..cut];
        assert!(!block.contains("Edge.Cuts"), "{block}");
        assert!(ROUNDED_KICAD_10.contains("(gr_arc"));
    }

    /// The reported case: a KiCad-saved rounded outline is measured, not 0 x 0.
    #[tokio::test]
    async fn a_kicad_10_rounded_outline_reports_its_size() {
        let report = estimate(ROUNDED_KICAD_10, json!({})).await;
        // Exact: the corner arcs' extrema come out of floating-point maths a
        // few femtometres off, and a size is reported at KiCad's 1 nm grid.
        assert_eq!(size(&report), (100.0, 50.0), "{report}");
        assert!(!warns_of_missing_outline(&report), "{report}");
    }

    #[tokio::test]
    async fn a_single_line_outline_still_reports_its_size() {
        let report = estimate(SINGLE_LINE, json!({})).await;
        assert_size(&report, (50.0, 40.0));
        assert!(!warns_of_missing_outline(&report), "{report}");
    }

    /// A D-shaped board: the arc bulges 10 mm past its endpoints, which both
    /// sit on the straight edge, so only the arc's extent gives the width.
    /// Hand-written: the fixtures' KiCad-saved arcs are corner fillets, which
    /// stay inside the box their neighbouring lines already span.
    #[tokio::test]
    async fn an_arc_counts_by_its_extent_not_its_endpoints() {
        let report = estimate(
            &board(
                "\t(gr_line\n\t\t(start 0 0)\n\t\t(end 0 20)\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
                 \t(gr_arc\n\t\t(start 0 0)\n\t\t(mid 10 10)\n\t\t(end 0 20)\n\t\t(layer \"Edge.Cuts\")\n\t)\n",
            ),
            json!({}),
        )
        .await;
        assert_size(&report, (10.0, 20.0));
    }

    /// KiCad 9's save of a 160 mm x 100 mm `gr_rect` outline.
    #[tokio::test]
    async fn a_rect_outline_reports_its_size() {
        let report = estimate(RECT_KICAD_9, json!({})).await;
        assert_size(&report, (160.0, 100.0));
    }

    /// No board in the fixtures has a circular outline, so this one is
    /// written by hand in KiCad 10's layout.
    #[tokio::test]
    async fn a_circle_outline_reports_its_diameter() {
        let report = estimate(
            &board("\t(gr_circle\n\t\t(center 50 50)\n\t\t(end 62.5 50)\n\t\t(layer \"Edge.Cuts\")\n\t)\n"),
            json!({}),
        )
        .await;
        assert_size(&report, (25.0, 25.0));
    }

    /// KiCad 11's save of two lines joined by half ellipses, which its own
    /// board statistics give as 80 x 40 mm (#1901).
    #[tokio::test]
    async fn an_elliptical_outline_reports_its_size() {
        let report = estimate(
            include_str!(
                "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/ellipse_arcs.kicad_pcb"
            ),
            json!({}),
        )
        .await;
        assert_size(&report, (80.0, 40.0));
    }

    /// pcbnew 10's save of a concave 12-vertex `gr_poly` outline spanning
    /// (103.42, 78.96)..(154.48, 116.96).
    #[tokio::test]
    async fn a_poly_outline_reports_its_size() {
        let report = estimate(POLY_KICAD_10, json!({})).await;
        assert_size(&report, (51.06, 38.0));
    }

    /// No outline: 0 x 0, and a warning that says so, so the zero is never
    /// read as a size. Graphics on other layers are not the outline.
    #[tokio::test]
    async fn a_board_without_an_outline_reports_zero_and_says_why() {
        let report = estimate(
            &board("\t(gr_rect\n\t\t(start 0 0)\n\t\t(end 30 20)\n\t\t(layer \"F.SilkS\")\n\t)\n"),
            json!({}),
        )
        .await;
        assert_size(&report, (0.0, 0.0));
        assert!(warns_of_missing_outline(&report), "{report}");
    }
}
