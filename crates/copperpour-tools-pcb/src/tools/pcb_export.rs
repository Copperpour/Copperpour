//! `pcb_export` toolset — Gerber, PDF, SVG, 3D, BOM, netlist, position file and
//! DXF/GenCAD/IPC-2581/ODB++ interchange formats. The Specctra DSN, zone refill
//! and DRC violation tools here are served in `autorouting`, `pcb_zones` and
//! `verification`.
//!
//! Most operations delegate to `kicad-cli` via the `cli` module. `refill_zones`
//! and revision-bound Specctra export use the KiCad IPC API.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::cli_refusal::{CliInput, output_name_refusal, output_refusal};
use crate::tools::subsheet::subsheet_refusal;
use crate::tools::{
    BoardBinding, ToolContext, ToolDef, extension_is, get_path, invalid_arg,
    malformed_file_refusal, require_array, with_bound_board_ipc_classified,
};
use anyhow::Context;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tokio::task;

use super::cli;
use super::export_layers::skipped_layers_refusal;

pub fn optional_string_array(
    args: &serde_json::Value,
    field: &str,
) -> Result<Vec<String>, CallToolResult> {
    let Some(value) = args.get(field) else {
        return Ok(Vec::new());
    };
    let Some(values) = value.as_array() else {
        return Err(invalid_arg(field, "must be an array"));
    };
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            value.as_str().map(String::from).ok_or_else(|| {
                invalid_arg(&format!("{field}[{index}]"), "must be a layer name string")
            })
        })
        .collect()
}

fn saved_layers(board_source: &str) -> anyhow::Result<Vec<copperpour_sexp::layers::Layer>> {
    board_layers(&copperpour_sexp::parser::parse_sexp(board_source)?)
}

/// The board's layers, in layer-table order. The stub KiCad writes for a new
/// project (`KICAD_MANAGER_FRAME::CreateNewProject`) has no table and loads
/// with KiCad's default one.
pub(super) fn board_layers(
    board: &copperpour_sexp::SexpNode,
) -> anyhow::Result<Vec<copperpour_sexp::layers::Layer>> {
    if board.head() != Some("kicad_pcb") {
        anyhow::bail!("not a (kicad_pcb ...) file");
    }
    if board.find("layers").is_none() {
        return Ok(copperpour_sexp::layers::default_layers());
    }
    let layers = copperpour_sexp::layers::layers(board);
    if layers.is_empty() {
        anyhow::bail!("the board's (layers) table is empty");
    }
    Ok(layers)
}

/// The board's layers that `keep` selects, in layer-table order.
fn declared_layers(
    board_source: &str,
    keep: fn(&copperpour_sexp::layers::Layer) -> bool,
) -> anyhow::Result<Vec<String>> {
    Ok(saved_layers(board_source)?
        .into_iter()
        .filter(keep)
        .map(|layer| layer.name)
        .collect())
}

/// Selects the layers to export from a saved board's source.
pub(super) type DefaultLayers = fn(&str) -> anyhow::Result<Vec<String>>;

pub(super) struct ResolvedLayers {
    pub(super) names: Vec<String>,
    pub(super) source: &'static str,
}

/// Resolve `layers` from `args`, falling back to `default` on the saved board
/// when omitted or empty. Refuses a list without a default, a board whose
/// layers cannot be read, and names KiCad does not know or the board lacks.
async fn resolve_export_layers(
    args: &serde_json::Value,
    input: &CliInput<'_>,
    default: Option<DefaultLayers>,
) -> anyhow::Result<Result<ResolvedLayers, CallToolResult>> {
    let layers = match optional_string_array(args, "layers") {
        Ok(layers) => layers,
        Err(error) => return Ok(Err(error)),
    };
    if layers.is_empty() && default.is_none() {
        return Ok(Err(invalid_arg("layers", "must name at least one layer")));
    }
    Ok(match read_saved_board(input).await? {
        Ok(source) => layers_of_board(layers, input.path, &source, default),
        Err(refusal) => Err(refusal),
    })
}

/// The saved board's source, or the refusal of a path or a file that gives none.
pub(super) async fn read_saved_board(
    input: &CliInput<'_>,
) -> anyhow::Result<Result<String, CallToolResult>> {
    if let Some(refusal) = input.open_refusal()? {
        return Ok(Err(refusal));
    }
    let board = input.path;
    match tokio::fs::read_to_string(board).await {
        Ok(source) => Ok(Ok(source)),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            Ok(Err(unreadable_board(board, error.to_string())))
        }
        Err(error) => Err(error).with_context(|| format!("cannot read board {}", board.display())),
    }
}

pub(super) fn unreadable_board(board: &Path, reason: String) -> CallToolResult {
    malformed_file_refusal(board, "Cannot read board", reason)
}

/// `layers`, or without any those `default` selects from the board's `source`.
pub(super) fn layers_of_board(
    layers: Vec<String>,
    board: &Path,
    source: &str,
    default: Option<DefaultLayers>,
) -> Result<ResolvedLayers, CallToolResult> {
    let unreadable = |error: anyhow::Error| unreadable_board(board, format!("{error:#}"));
    if let Some(default) = default.filter(|_| layers.is_empty()) {
        return Ok(ResolvedLayers {
            names: default(source).map_err(unreadable)?,
            source: super::board_source::FROM_SAVED_BOARD,
        });
    }
    let table = saved_layers(source).map_err(unreadable)?;
    match skipped_layers_refusal(&layers, &table) {
        Some(refusal) => Err(refusal),
        None => Ok(ResolvedLayers {
            names: layers,
            source: super::board_source::FROM_ARGUMENT,
        }),
    }
}

/// Attach provenance for a saved-board `kicad-cli` export with one output entry.
fn attach_saved_cli_provenance(
    body: &mut serde_json::Value,
    ctx: &ToolContext,
    board: &Path,
    artifact_key: &str,
) {
    super::board_source::provenance(
        body,
        json!({
            "board": super::board_source::FROM_SAVED_BOARD,
            artifact_key: super::board_source::FROM_KICAD_CLI,
        }),
        super::board_source::saved_snapshot_evidence(ctx, board),
    );
}

enum SinglePagePlot {
    Pdf,
    Svg,
}

/// Default Gerber selection for a fabrication package: every enabled copper
/// layer plus solder mask, silkscreen, and the board outline. It deliberately
/// excludes drawings, comments, adhesive, courtyard, fab, and margin layers.
pub fn standard_gerber_layers(board_source: &str) -> anyhow::Result<Vec<String>> {
    let layers = declared_layers(board_source, |layer| {
        layer.is_copper()
            || matches!(
                layer.name.as_str(),
                "F.Mask" | "B.Mask" | "F.SilkS" | "B.SilkS" | "Edge.Cuts"
            )
    })?;
    if layers.is_empty() {
        anyhow::bail!("board declares no standard fabrication layers");
    }
    Ok(layers)
}

/// The front view, bottom to top: `kicad-cli` draws a single-page plot in
/// `--layers` order, so the silkscreen goes over the mask openings.
const FRONT_VIEW: [&str; 4] = ["F.Cu", "F.Mask", "F.SilkS", "Edge.Cuts"];

/// [`FRONT_VIEW`] of the other side.
const BACK_VIEW: [&str; 4] = ["B.Cu", "B.Mask", "B.SilkS", "Edge.Cuts"];

/// Default selection for a single-page PDF or SVG: the board seen from the
/// front. `kicad-cli` needs at least one layer and has no "visible layers"
/// option, and stacking every copper layer on one page is unreadable.
pub(crate) fn front_view_layers(board_source: &str) -> anyhow::Result<Vec<String>> {
    view_layers(board_source, FRONT_VIEW)
}

/// The board seen from the back, as [`front_view_layers`] is from the front.
pub(super) fn back_view_layers(board_source: &str) -> anyhow::Result<Vec<String>> {
    view_layers(board_source, BACK_VIEW)
}

fn view_layers(board_source: &str, view: [&str; 4]) -> anyhow::Result<Vec<String>> {
    let declared = declared_layers(board_source, |_| true)?;
    let layers = view
        .into_iter()
        .filter(|name| declared.iter().any(|layer| layer == name))
        .map(String::from)
        .collect::<Vec<_>>();
    if layers.is_empty() {
        anyhow::bail!("board declares none of {}", view.join(", "));
    }
    Ok(layers)
}

pub fn validate_position_values(
    format: &str,
    side: &str,
    units: &str,
) -> Result<(), (&'static str, String)> {
    if !matches!(format, "csv" | "gerber") {
        return Err((
            "format",
            format!("must be 'csv' or 'gerber', got '{format}'"),
        ));
    }
    if !matches!(side, "front" | "back" | "both") {
        return Err((
            "side",
            format!("must be 'front', 'back', or 'both', got '{side}'"),
        ));
    }
    if !matches!(units, "mm" | "in") {
        return Err(("units", format!("must be 'mm' or 'in', got '{units}'")));
    }
    if format == "gerber" && side == "both" {
        return Err((
            "side",
            "Gerber position output supports only 'front' or 'back'".to_string(),
        ));
    }
    Ok(())
}

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    vec![
        super::pcb_board::page_fit::tool(),
        tool!(
            "export_gerber",
            "Export Gerber production files from the saved .kicad_pcb file on disk (unsaved KiCad \
             editor changes are excluded) using kicad-cli and report provenance. By default \
             Copperpour selects all enabled copper layers, masks, silkscreens, and Edge.Cuts \
             while excluding documentation-only layers.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output_dir": { "type": "string", "description": "Directory to write Gerber files into" },
                    "layers": {
                        "type": "array",
                        "description": "Exact layer names to export. Omit or pass an empty array to auto-select enabled copper, F/B.Mask, F/B.SilkS, and Edge.Cuts. A name KiCad does not know or a layer the board does not have refuses the call.",
                        "items": { "type": "string" }
                    },
                    "drill_file": { "type": "boolean", "description": "Also generate Excellon drill file", "default": true },
                    "subtract_soldermask": { "type": "boolean", "description": "Clear the silkscreen wherever the solder mask is open, so none prints on pads (KiCad's \"Subtract soldermask from silkscreen\"). Only the silkscreen files change. The setting saved in the board is not used", "default": false }
                },
                "required": ["board", "output_dir"]
            }),
            |args, ctx| async move { handle_export_gerber(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "export_pdf",
            "Export the saved .kicad_pcb layout on disk (unsaved KiCad editor changes are excluded) \
             to a PDF file using kicad-cli and report provenance.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Output PDF file path" },
                    "layers": {
                        "type": "array",
                        "description": "Exact layer names to plot on one page. Omit or pass an empty array for the front view: F.Cu, F.Mask, F.SilkS, and Edge.Cuts. A name KiCad does not know or a layer the board does not have refuses the call.",
                        "items": { "type": "string" }
                    },
                    "black_and_white": { "type": "boolean", "description": "Render in black and white", "default": false }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move {
                handle_export_single_page(args, ctx, SinglePagePlot::Pdf).await
            }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "export_svg",
            "Export the saved .kicad_pcb layout on disk (unsaved KiCad editor changes are excluded) \
             to an SVG file using kicad-cli and report provenance.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Output SVG file path" },
                    "layers": {
                        "type": "array",
                        "description": "Exact layer names to plot on one page. Omit or pass an empty array for the front view: F.Cu, F.Mask, F.SilkS, and Edge.Cuts. A name KiCad does not know or a layer the board does not have refuses the call.",
                        "items": { "type": "string" }
                    },
                    "black_and_white": { "type": "boolean", "description": "Render in black and white", "default": false }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move {
                handle_export_single_page(args, ctx, SinglePagePlot::Svg).await
            }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        super::board_render::tool(),
        tool!(
            "export_3d",
            "Export the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) \
             as a 3D model (STEP or VRML) using kicad-cli and report provenance.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Output file path (.step or .wrl)" },
                    "format": {
                        "type": "string",
                        "description": "Export format: 'step' (default) or 'vrml'",
                        "default": "step"
                    },
                    "include_unspecified": {
                        "type": "boolean",
                        "description": "Include footprints with unspecified 3D models",
                        "default": false
                    }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move { handle_export_3d(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "check_3d_models",
            "Audit placed footprints in the saved .kicad_pcb file (unsaved editor changes are not included) for missing 3D models or broken/unresolvable model file paths before export_3d. Includes hidden models; embedded models are resolved from footprint or board embedded_files. Reports provenance.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "include_dnp": { "type": "boolean", "description": "Include Do-Not-Populate (dnp) footprints in the check", "default": false },
                    "include_board_only": { "type": "boolean", "description": "Include board_only mechanical footprints in the check", "default": false }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_check_3d_models(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::SavedSnapshot),
        tool!(
            "export_bom",
            "Generate a Bill of Materials (BOM) CSV from the schematic's component data. A child \
             sheet that kicad-cli refuses (KiCad 11) is refused naming the project's root; export \
             the root with `${SHEETPATH}` in `fields` to tell the sheets apart.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file (BOM uses schematic data)" },
                    "output": { "type": "string", "description": "Output CSV file path" },
                    "format": {
                        "type": "string",
                        "enum": ["csv"],
                        "description": "BOM format. KiCad 10's schematic BOM export is CSV.",
                        "default": "csv"
                    },
                    "fields": {
                        "type": "string",
                        "description": "Ordered, comma-separated columns to export, e.g. 'Reference,Value,Footprint,MPN,${QUANTITY}'. Any schematic field name works — this is how MPN/LCSC columns reach the fab. Omit for KiCAD's default Reference,Value,Footprint,QUANTITY,DNP."
                    },
                    "labels": {
                        "type": "string",
                        "description": "Ordered, comma-separated column headings matching 'fields'. Omit to label each column with its field name."
                    },
                    "group_by": {
                        "type": "string",
                        "description": "Comma-separated fields whose matching references collapse into one row, e.g. 'Value,Footprint'. Omit for one row per symbol."
                    },
                    "exclude_dnp": {
                        "type": "boolean",
                        "description": "Exclude 'Do Not Place' components",
                        "default": true
                    }
                },
                "required": ["schematic", "output"]
            }),
            |args, ctx| async move { handle_export_bom(args, ctx).await }
        ),
        super::interactive_bom::tool(),
        tool!(
            "export_netlist",
            "Export a netlist file from the saved board or schematic on disk (unsaved KiCad editor \
             changes are excluded) and report provenance. format 'ipc' writes the board's IPC-D-356 \
             netlist (kicad-cli `pcb export ipcd356`). format 'kicad' writes a KiCad netlist, which \
             kicad-cli can only produce from the schematic: given a .kicad_pcb it is exported \
             from the root schematic of the same name beside the board (reported as \
             `source_schematic`), and refused when that schematic does not exist. For formats \
             'spice' and 'spicemodel', `unmodeled_references` lists the parts KiCad wrote without \
             a simulation model.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to the .kicad_pcb file. For format 'kicad' the netlist comes from the <board name>.kicad_sch beside it; a .kicad_sch path is also accepted directly." },
                    "output": { "type": "string", "description": "Output netlist file path" },
                    "format": {
                        "type": "string",
                        "description": "Netlist format: 'ipc' (IPC-D-356, from the board), or a schematic netlist format: 'kicad', 'kicadxml', 'cadstar', 'orcadpcb2', 'spice', 'spicemodel', 'pads' or 'allegro'. Any other name is refused before kicad-cli runs.",
                        "default": "kicad"
                    }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move { handle_export_netlist(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "export_position_file",
            "Generate a component placement (pick-and-place) position file for SMT assembly from \
             the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) and \
             report provenance. KiCad automatically omits footprints marked exclude_from_pos_files.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Output position file path" },
                    "format": {
                        "type": "string",
                        "description": "File format: 'csv' (default) or 'gerber'",
                        "enum": ["csv", "gerber"],
                        "default": "csv"
                    },
                    "side": {
                        "type": "string",
                        "description": "Board side: 'front', 'back', or 'both'",
                        "enum": ["front", "back", "both"],
                        "default": "both"
                    },
                    "units": {
                        "type": "string",
                        "description": "Coordinate units for CSV: 'mm' (default) or 'in'. Gerber position output has format-defined units.",
                        "enum": ["mm", "in"],
                        "default": "mm"
                    }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move { handle_export_position_file(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "export_dxf",
            "Export the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) \
             to DXF using kicad-cli, one file per layer KiCad plots, and report provenance. \
             'files' lists only the files this call wrote; other files already in \
             output_dir are left in place and not reported. \
             Useful for mechanical CAD interchange (enclosures, panelization, laser cutting).",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output_dir": { "type": "string", "description": "Directory to write DXF files into (one per plotted layer)" },
                    "layers": {
                        "type": "array",
                        "description": "Layer names to export, e.g. ['Edge.Cuts', 'F.Cu']. A name KiCad does not know or a layer the board does not have refuses the call.",
                        "items": { "type": "string" }
                    }
                },
                "required": ["board", "output_dir", "layers"]
            }),
            |args, ctx| async move { handle_export_dxf(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "export_gencad",
            "Export the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) \
             in GenCAD format using kicad-cli and report provenance. GenCAD is accepted by some \
             CAM and test-fixture tooling as an alternative to a raw Gerber bundle.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Output .cad file path" }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move { handle_export_gencad(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "export_ipc2581",
            "Export the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) \
             in IPC-2581 format using kicad-cli and report provenance. IPC-2581 is a unified \
             fabrication/assembly/test data format accepted by many contract manufacturers \
             as an alternative to a Gerber + drill + BOM + pick-and-place bundle.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Output file path. KiCad writes an IPC-2581 .xml file there, or with 'compress' a zip archive under the same name, so give a .zip name then" },
                    "units": { "type": "string", "description": "Output units: 'mm' (default) or 'in'", "default": "mm" },
                    "compress": { "type": "boolean", "description": "Write a zip archive holding '<output stem>.xml' to 'output' instead of the XML itself. KiCad does not change the output name.", "default": false }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move { handle_export_ipc2581(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        tool!(
            "export_odb",
            "Export the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) \
             in ODB++ format using kicad-cli and report provenance. ODB++ is a unified fabrication \
             data format accepted by many fab houses as an alternative to a Gerber + drill bundle.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Output path. KiCad writes one archive file there for 'zip' or 'tgz' (it does not add an extension), or with compression 'none' a directory holding the ODB++ tree" },
                    "units": { "type": "string", "description": "Output units: 'mm' (default) or 'in'", "default": "mm" },
                    "compression": { "type": "string", "description": "Compression mode: 'zip' (default) or 'tgz' writes one archive file at 'output'; 'none' writes an uncompressed directory there", "default": "zip" }
                },
                "required": ["board", "output"]
            }),
            |args, ctx| async move { handle_export_odb(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
    ]
}

/// `export_specctra_dsn`, served in the `autorouting` toolset.
pub(super) fn specctra_dsn_tool() -> ToolDef {
    tool!(
        "export_specctra_dsn",
        "Export a revision-bound Specctra DSN plus reverse manifest from the exact live \
         KiCad PCB editor revision. Requires the named board open with IPC enabled. Shared \
         import-safety checks run first in every mode (`plan_blocked` on unsupported \
         boards or rules): an even 2-32-layer copper stack, \
         representable SMD and all-copper through-hole pads on either side (non-plated \
         holes become image keep-outs), complete \
         effective routing rules, a custom rules file (.kicad_dru) that parses (the DSN \
         carries none of its rules: a file whose every rule has only annular_width, \
         hole_size or silk_clearance constraints, no layer clause and a condition of only \
         A.Type == 'Pad' / A.Pad_Type == '<type>' tests joined by && binds nothing a route \
         creates, and its rules are listed in `custom_rules_not_carried`; any other file's \
         rules are listed in `custom_rules_for_router`, and route_specctra_dsn hands the \
         file to Freerouting; either file is bound to the manifest by its SHA-256, the SES \
         import refuses once it changes, and its candidate DRC checks every rule), \
         only representable routing rule \
         areas (straight, whole-micrometre vertices, no placement or cutouts), and no unlocked \
         tracks/vias or routed arcs. Supported netted copper zones become planes, and \
         supported rule areas become keep-outs (`keepout`, `wire_keepout`, `via_keepout`). \
         A rule area that allows both tracks and vias (only copper fills, pads or footprints \
         restricted) puts no constraint on routing: it is recorded in the manifest as \
         `fill_only`, listed in `rule_areas_not_exported` and not written to the DSN; refill \
         and DRC enforce it after apply. A full keep-out that KiCad's native exporter writes for \
         such an area is removed and counted in `native_keepouts_dropped`. Locked \
         straight tracks and through vias are preserved. The default 'disable' uses only the \
         Rust writer, requiring one closed Edge.Cuts loop, chained as KiCad chains the shapes \
         the board and its footprints draw (lines, arcs, rectangles, circles, polygons and \
         curves, flattened within board max_error, a polygon's own arcs at 1 um); a loop \
         inside it, and a footprint's closed loop with a pad outside it, is written as a \
         keep-out. What it refuses follows what KiCad's export writes. Where KiCad writes only \
         the bounding box of the Edge.Cuts shapes in place of the board (an outline that is \
         open or crosses itself, a loop of fewer than three points or of no area), the \
         refusal is `plan_blocked`: fix the outline, as the native exporter would write \
         that box and not the board. Where KiCad builds the outline and Rust cannot match it \
         (more than one outline, loops that cross or touch, an outline through one vertex \
         twice, an edge shorter than the DSN's micrometre, and a trapezoid or \
         non-normal-padstack pad in a footprint's loop), the refusal is `plan_blocked`. \
         Native export can help only after the shared checks pass. A custom-shape pad \
         is also `plan_blocked` in Rust; \
         the native exporter writes custom pads, and adoption checks that each is one \
         polygon on each of its layers. A non-plated slot is a keep-out of the Rust writer's \
         DSN only: adoption does not read the keep-outs KiCad writes for holes, so it \
         refuses such a board (`plan_blocked` under 'require'; 'prefer' falls back). The Rust \
         writer reads max_error and the minimum hole clearance from the saved .kicad_pro, so \
         save the project after a Board Setup change. With 'prefer'/'require', KiCad 11 \
         PCB Editor first runs its IPC exporter (no plugin; headless servers refused); \
         KiCad 10 tries the ActionPlugin bridge. Validation checks identities without \
         Rust outline checks, so native outlines may carry what Rust refuses. 'prefer' \
         falls back to Rust (with Rust limits) if native fails or is invalid; 'require' \
         never falls back. \
         Source revision and manifest validation remain mandatory for either writer. \
         `nets_to_route` or `nets_not_to_route` (Rust writer only) leaves the other nets in \
         the DSN with their pins, planes and locked copper, in `copperpour_unrouted_*` \
         classes with their rule group's rules, which route_specctra_dsn tells Freerouting \
         to ignore; the response and manifest list them as `unrouted_nets`, and the SES \
         import refuses a session that routes one.",
        json!({
            "type": "object",
            "properties": {
                "board": {
                    "type": "string",
                    "description": "Path to the .kicad_pcb file currently open in KiCad PCB Editor"
                },
                "output": {
                    "type": "string",
                    "description": "New .dsn file path. Existing files are never replaced."
                },
                "manifest_output_path": {
                    "type": "string",
                    "description": "Optional new reverse-manifest JSON path. Defaults to <output>.copperpour.json. Existing files are never replaced."
                },
                "native_bridge_mode": {
                    "type": "string",
                    "enum": ["prefer", "require", "disable"],
                    "default": "disable",
                    "description": "Native-export policy after shared checks: default 'disable' uses Rust only; 'prefer' tries KiCad 11 IPC export (or the KiCad 10 bridge), then Rust if unavailable, failed or invalid; 'require' tries native and never falls back. Rust-only limits (outline geometry and custom-shape pads) apply only when Rust is used."
                },
                "nets_to_route": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string", "minLength": 1 },
                    "description": "Route only these nets. Every other net stays in the DSN with its pins, planes and locked copper, in a copperpour_unrouted_* class that route_specctra_dsn tells Freerouting to ignore. Each must be a net a pad is on, and not with nets_not_to_route. Rust writer only: refused unless native_bridge_mode is 'disable'."
                },
                "nets_not_to_route": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string", "minLength": 1 },
                    "description": "Route every net except these, for example GND when copper pours already connect it. At least one net must be left to route. Rust writer only: refused unless native_bridge_mode is 'disable'."
                }
            },
            "required": ["board", "output"]
        }),
        |args, ctx| async move { handle_export_specctra_dsn(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LiveOnly)
}

/// `refill_zones`, served in the `pcb_zones` toolset.
pub(super) fn refill_zones_tool() -> ToolDef {
    tool!(
        "refill_zones",
        "Refill all copper pour zones on the board. KiCad IPC refills the complete board; per-zone selection is not available. Requires a running KiCad instance with IPC enabled.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_refill_zones(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LiveOnly)
}

/// `get_drc_violations`, served in the `verification` toolset.
pub(super) fn drc_violations_tool() -> ToolDef {
    tool!(
        "get_drc_violations",
        "Run the Design Rule Check (DRC) on the PCB and return a list of violations. \
         The output is handy to bundle alongside Gerbers when preparing a build \
         package. For interactive / iterative DRC work, prefer `run_drc` for \
         error/warning counts. \
         Both report the saved board snapshot checked and whether coverage was complete. \
         `custom_rules_diagnostic` is set when the project's custom rules cannot be taken as checked.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "output": { "type": "string", "description": "Optional path to write DRC report JSON" },
                "live_board": { "type": "boolean", "default": false, "description": "Run KiCad 11's own DRC on the board open in the PCB Editor, unsaved changes included, without saving. Replaces the editor's DRC markers. Checks zone fills as they are (call refill_zones first) and no schematic parity. Not with sync_live_board, refill_zones or skip_creepage." },
                "sync_live_board": { "type": "boolean", "default": false, "description": "Bind the requested open board, optionally refill, save and verify its persisted snapshot before CLI DRC. Finish other mutations first." },
                "refill_zones": { "type": "boolean", "default": false, "description": "Refill before checking: persisted IPC fill with sync_live_board, analysis-only CLI fill otherwise." },
                "limit": { "type": "integer", "minimum": 0, "default": 50, "description": "Maximum violations to display (0 for counts only). Full DRC and output report are unaffected; shown/truncated describe the displayed list." },
                "severity": {
                    "type": "string",
                    "description": "Minimum severity to include: 'error', 'warning' (default), 'info'",
                    "default": "warning"
                }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_get_drc_violations(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::CliSaved)
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_export_gerber(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output_dir = get_path(args, "output_dir")?;
    let drill = args["drill_file"].as_bool().unwrap_or(true);
    let subtract_soldermask = args["subtract_soldermask"].as_bool().unwrap_or(false);

    let input = CliInput {
        path: &board,
        field: "board",
        operation: "export_gerber",
    };
    let layers = match resolve_export_layers(args, &input, Some(standard_gerber_layers)).await? {
        Ok(layers) => layers,
        Err(error) => return Ok(error),
    };
    let layer_refs = layers.names.iter().map(String::as_str).collect::<Vec<_>>();

    // Ensure output dir exists
    tokio::fs::create_dir_all(&output_dir).await?;

    let cli = &ctx.config.kicad_cli;
    let mut verified_files =
        cli::export_gerber(cli, &board, &output_dir, &layer_refs, subtract_soldermask).await?;

    if drill {
        // kicad-cli also has a dedicated drill export. Its --output is a
        // directory: the gerber directory itself, so the PTH and NPTH files
        // land beside the gerbers the way a fab expects them. The previous
        // `output_dir.join("drill.drl")` made KiCad create a *directory*
        // called drill.drl and bury the drill files inside it, where the
        // listing below never saw them.
        verified_files.extend(cli::export_drill(cli, &board, &output_dir).await?);
    }

    // Report only files that this export path verified as regular and
    // non-empty; never echo a directory listing containing stale artifacts.
    let mut files = verified_files
        .iter()
        .filter_map(|path| path.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .collect::<Vec<_>>();
    files.sort();

    let mut sources = json!({
        "board": super::board_source::FROM_SAVED_BOARD,
        "layers": layers.source,
        "gerbers": super::board_source::FROM_KICAD_CLI,
    });
    if drill {
        sources["drill"] = json!(super::board_source::FROM_KICAD_CLI);
    }
    let mut body = json!({
        "success": true,
        "output_dir": output_dir.to_str().unwrap_or(""),
        "layers": layers.names,
        "subtract_soldermask": subtract_soldermask,
        "files": files
    });
    super::board_source::provenance(
        &mut body,
        sources,
        super::board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&body))
}

async fn handle_export_single_page(
    args: &serde_json::Value,
    ctx: &ToolContext,
    plot: SinglePagePlot,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;

    let (artifact_key, format, operation) = match plot {
        SinglePagePlot::Pdf => ("pdf", "PDF", "export_pdf"),
        SinglePagePlot::Svg => ("svg", "SVG", "export_svg"),
    };
    if let Some(refusal) = output_name_refusal(&output, format) {
        return Ok(refusal);
    }
    let input = CliInput {
        path: &board,
        field: "board",
        operation,
    };
    let layers = match resolve_export_layers(args, &input, Some(front_view_layers)).await? {
        Ok(layers) => layers,
        Err(error) => return Ok(error),
    };
    let layer_refs: Vec<&str> = layers.names.iter().map(String::as_str).collect();
    let black_and_white = args["black_and_white"].as_bool().unwrap_or(false);

    let cli = &ctx.config.kicad_cli;
    let exported = match plot {
        SinglePagePlot::Pdf => {
            cli::export_pdf(cli, &board, &output, &layer_refs, black_and_white).await
        }
        SinglePagePlot::Svg => {
            cli::export_svg_pcb(cli, &board, &output, &layer_refs, black_and_white).await
        }
    };
    if let Err(error) = exported {
        // `None` is a failure that stays reportable.
        return output_refusal(&error, artifact_key)
            .or_else(|| input.cli_refusal(error.as_ref(), cli))
            .ok_or(error);
    }

    let mut body = json!({
        "success": true,
        "output": output.to_str().unwrap_or(""),
        "layers": layers.names,
        "black_and_white": black_and_white
    });
    super::board_source::provenance(
        &mut body,
        json!({
            "board": super::board_source::FROM_SAVED_BOARD,
            "layers": layers.source,
            artifact_key: super::board_source::FROM_KICAD_CLI,
        }),
        super::board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&body))
}

async fn handle_export_3d(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;
    let format = args["format"].as_str().unwrap_or("step");
    let include_unspecified = args["include_unspecified"].as_bool().unwrap_or(false);

    let cli = &ctx.config.kicad_cli;
    cli::export_3d(cli, &board, &output, format, include_unspecified).await?;

    let mut body = json!({
        "success": true,
        "format": format,
        "include_unspecified": include_unspecified,
        "output": output.to_str().unwrap_or("")
    });
    attach_saved_cli_provenance(&mut body, ctx, &board, "model_3d");
    Ok(CallToolResult::json(&body))
}

pub(super) fn footprint_has_attr(fp: &copperpour_sexp::SexpNode, flag: &str) -> bool {
    fp.find("attr")
        .and_then(|a| a.children())
        .is_some_and(|children| children.iter().skip(1).any(|c| c.as_str() == Some(flag)))
}

fn resolve_3d_model_path(model_path: &str, board_dir: Option<&Path>) -> Option<PathBuf> {
    if model_path.starts_with("${") {
        return super::library::expand_lib_uri(model_path, board_dir).filter(|p| p.is_file());
    }
    let p = Path::new(model_path);
    if p.is_relative() {
        let resolved = board_dir?.join(p);
        return resolved.is_file().then_some(resolved);
    }
    p.is_file().then(|| p.to_path_buf())
}

fn has_embedded_model(owner: &copperpour_sexp::SexpNode, name: &str) -> bool {
    owner.find("embedded_files").is_some_and(|files| {
        files.find_all("file").iter().any(|file| {
            file.find("name")
                .and_then(|n| n.get(1))
                .and_then(|n| n.as_str())
                == Some(name)
        })
    })
}

fn model_is_present(
    model_path: &str,
    footprint: &copperpour_sexp::SexpNode,
    board: &copperpour_sexp::SexpNode,
    board_dir: Option<&Path>,
) -> bool {
    if let Some(name) = model_path.strip_prefix("kicad-embed://") {
        return !name.is_empty()
            && (has_embedded_model(footprint, name) || has_embedded_model(board, name));
    }
    !model_path.is_empty() && resolve_3d_model_path(model_path, board_dir).is_some()
}

async fn handle_check_3d_models(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_str = match crate::tools::require_str(args, "board") {
        Ok(s) => s,
        Err(e) => return Ok(e),
    };
    if board_str.trim().is_empty() {
        return Ok(crate::tools::invalid_arg("board", "must not be empty"));
    }
    let board = PathBuf::from(board_str);
    let include_dnp = match crate::tools::opt_bool_flag(args, "include_dnp") {
        Ok(v) => v.unwrap_or(false),
        Err(e) => return Ok(e),
    };
    let include_board_only = match crate::tools::opt_bool_flag(args, "include_board_only") {
        Ok(v) => v.unwrap_or(false),
        Err(e) => return Ok(e),
    };

    let content = tokio::fs::read_to_string(&board).await?;
    let root = copperpour_sexp::parse_sexp(&content)?;
    if root.head() != Some("kicad_pcb") {
        return Ok(crate::tools::invalid_arg(
            "board",
            "file root is not 'kicad_pcb'",
        ));
    }
    let board_dir = board.parent();

    let footprints = root.find_all("footprint");
    let total_footprints = footprints.len();
    let mut checked_footprints = 0usize;
    let mut ok_count = 0usize;
    let mut skipped_dnp = 0usize;
    let mut skipped_board_only = 0usize;
    let mut missing_models: Vec<serde_json::Value> = Vec::new();
    let mut broken_models: Vec<serde_json::Value> = Vec::new();

    for fp in footprints {
        if !include_dnp && footprint_has_attr(fp, "dnp") {
            skipped_dnp += 1;
            continue;
        }
        if !include_board_only && footprint_has_attr(fp, "board_only") {
            skipped_board_only += 1;
            continue;
        }
        checked_footprints += 1;
        let reference = copperpour_sexp::board::footprint_reference_str(fp).unwrap_or_default();
        let footprint_id = fp.get(1).and_then(|n| n.as_str()).unwrap_or("").to_string();
        let models = fp.find_all("model");
        if models.is_empty() {
            missing_models.push(json!({
                "reference": reference,
                "footprint_id": footprint_id,
            }));
            continue;
        }
        let mut any_broken = false;
        for model in models {
            let model_path = model.get(1).and_then(|n| n.as_str()).unwrap_or("");
            if !model_is_present(model_path, fp, &root, board_dir) {
                any_broken = true;
                broken_models.push(json!({
                    "reference": reference,
                    "footprint_id": footprint_id,
                    "model_path": model_path,
                }));
            }
        }
        if !any_broken {
            ok_count += 1;
        }
    }

    let missing_count = missing_models.len();
    let broken_count = broken_models.len();
    let verdict = if missing_count == 0 && broken_count == 0 {
        "READY"
    } else {
        "ISSUES_FOUND"
    };

    let mut body = json!({
        "verdict": verdict,
        "board": board.to_string_lossy(),
        "total_footprints": total_footprints,
        "checked_footprints": checked_footprints,
        "ok_count": ok_count,
        "missing_count": missing_count,
        "broken_count": broken_count,
        "skipped_dnp": skipped_dnp,
        "skipped_board_only": skipped_board_only,
        "missing_models": missing_models,
        "broken_models": broken_models,
    });
    super::board_source::provenance(
        &mut body,
        json!({ "footprints": super::board_source::FROM_SAVED_BOARD }),
        super::board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&body))
}

async fn handle_export_bom(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let schematic = get_path(args, "schematic")?;
    let output = get_path(args, "output")?;
    let format = args["format"].as_str().unwrap_or("csv");
    if format != "csv" {
        let reason = format!("only 'csv' is supported, got '{format}'");
        return Ok(invalid_arg("format", reason));
    }
    let options = cli::BomOptions {
        fields: args["fields"].as_str(),
        labels: args["labels"].as_str(),
        group_by: args["group_by"].as_str(),
        // The schema has advertised this default since the tool shipped; the
        // handler never read it, so DNP parts landed in every BOM.
        exclude_dnp: args["exclude_dnp"].as_bool().unwrap_or(true),
    };

    let cli = &ctx.config.kicad_cli;
    if let Err(error) = cli::export_bom(cli, &schematic, &output, &options).await {
        return subsheet_refusal(error, "schematic");
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "success": true,
            "output": output.to_str().unwrap_or(""),
            "format": format,
            "fields": options.fields,
            "exclude_dnp": options.exclude_dnp
        }))
        .unwrap(),
    ))
}

async fn handle_export_netlist(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;
    let format = args["format"].as_str().unwrap_or("kicad");

    let source = match netlist_source(&board, format) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    let cli = &ctx.config.kicad_cli;
    let mut response = json!({
        "success": true,
        "format": format,
        "output": output.to_str().unwrap_or("")
    });
    match &source {
        NetlistSource::Board(board) => {
            cli::export_ipcd356(cli, board, &output).await?;
            attach_saved_cli_provenance(&mut response, ctx, board, "netlist");
        }
        NetlistSource::Schematic(schematic) => {
            if let Err(error) = cli::export_netlist(cli, schematic, &output, format).await {
                return subsheet_refusal(error, "board");
            }
            response["source_schematic"] = json!(schematic.to_str().unwrap_or(""));
            super::board_source::provenance(
                &mut response,
                json!({
                    "schematic": super::board_source::FROM_SAVED_SCHEMATIC,
                    "netlist": super::board_source::FROM_KICAD_CLI,
                }),
                super::board_source::saved_schematic_evidence(schematic),
            );
            cli::attach_unmodeled_references(&mut response, format, &output)?;
        }
    }

    Ok(CallToolResult::json(&response))
}

/// The file `export_netlist` hands to kicad-cli.
#[derive(Debug, PartialEq)]
enum NetlistSource {
    /// `pcb export ipcd356` on the board.
    Board(PathBuf),
    /// `sch export netlist` on a schematic.
    Schematic(PathBuf),
}

/// The schematic netlist formats `export_netlist` names in a refusal: KiCad
/// 10's `sch export netlist --format` values, with `kicad` for `kicadsexpr`.
const SCHEMATIC_NETLIST_FORMATS: [&str; 8] = [
    "kicad",
    "kicadxml",
    "cadstar",
    "orcadpcb2",
    "spice",
    "spicemodel",
    "pads",
    "allegro",
];

/// The names `export_netlist` takes for IPC-D-356.
fn is_ipcd356_format(format: &str) -> bool {
    matches!(
        format.to_ascii_lowercase().as_str(),
        "ipc" | "ipcd356" | "ipc-d-356" | "ipc_d_356" | "d356"
    )
}

/// Which file a netlist in `format` is exported from, given the `board`
/// argument. kicad-cli has two unrelated commands: `pcb export ipcd356` reads
/// a board, and `sch export netlist` reads a schematic, does not load a
/// `.kicad_pcb` and has no IPC-D-356 format (#155). So every format but
/// IPC-D-356 needs the schematic, which for a board path is the root schematic
/// KiCad keeps beside it under the same name.
fn netlist_source(input: &Path, format: &str) -> Result<NetlistSource, CallToolResult> {
    let is_board = extension_is(input, "kicad_pcb");
    if is_ipcd356_format(format) {
        if extension_is(input, "kicad_sch") {
            return Err(invalid_arg(
                "board",
                "an IPC-D-356 netlist is exported from the board; pass the .kicad_pcb file",
            ));
        }
        return Ok(NetlistSource::Board(input.to_path_buf()));
    }
    // kicad-cli answered a name it does not know with "Invalid format" only
    // after it ran; refuse it here, naming the formats there are (#155).
    if cli::netlist_cli_format(format).is_none() {
        return Err(invalid_arg(
            "format",
            format!(
                "unknown netlist format '{format}'; use 'ipc' (IPC-D-356, from the board) or a \
                 schematic netlist format: {}",
                SCHEMATIC_NETLIST_FORMATS.join(", ")
            ),
        ));
    }
    if !is_board {
        return Ok(NetlistSource::Schematic(input.to_path_buf()));
    }
    let schematic = input.with_extension("kicad_sch");
    if schematic.is_file() {
        return Ok(NetlistSource::Schematic(schematic));
    }
    Err(invalid_arg(
        "board",
        format!(
            "a '{format}' netlist is exported from the schematic, not the board, and no \
             schematic '{}' exists beside this board; pass the root .kicad_sch file here or \
             to generate_netlist, or use format 'ipc' for the board's IPC-D-356 netlist",
            schematic.display()
        ),
    ))
}

fn default_specctra_manifest_path(output_path: &Path) -> PathBuf {
    let mut name = output_path.as_os_str().to_os_string();
    name.push(".copperpour.json");
    PathBuf::from(name)
}

fn existing_export_targets(paths: &[&Path]) -> Vec<String> {
    paths
        .iter()
        .filter(|path| path.exists())
        .map(|path| path.display().to_string())
        .collect()
}

fn write_specctra_export_pair(
    output_path: &Path,
    dsn: &str,
    manifest_output_path: &Path,
    manifest: &str,
) -> anyhow::Result<()> {
    if let Some(parent) = output_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create DSN output directory {}", parent.display()))?;
    }
    if let Some(parent) = manifest_output_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create manifest output directory {}", parent.display()))?;
    }

    // Both writes are create-new and individually atomic. If the second write
    // loses a race, remove only the exact DSN this call just created so callers
    // never receive half of a routing job.
    copperpour_sexp::write_new_atomic(output_path, dsn)
        .with_context(|| format!("create DSN {}", output_path.display()))?;
    if let Err(error) = copperpour_sexp::write_new_atomic(manifest_output_path, manifest) {
        let cleanup = std::fs::remove_file(output_path);
        if let Err(cleanup_error) = cleanup {
            return Err(anyhow::anyhow!(error)).context(format!(
                "create manifest {} failed and cleanup of newly-created DSN {} also failed: {cleanup_error}",
                manifest_output_path.display(),
                output_path.display()
            ));
        }
        return Err(anyhow::anyhow!(error))
            .with_context(|| format!("create manifest {}", manifest_output_path.display()));
    }
    Ok(())
}

/// The nets an export routes (#1654): `None` without a selection, else the
/// argument given and its nets, as `nets_to_route` or `nets_not_to_route`.
type NetSelection = (
    &'static str,
    Option<BTreeSet<String>>,
    Option<BTreeSet<String>>,
);

/// Reads `nets_to_route` and `nets_not_to_route`. Each is a nonempty array of
/// distinct net names, at most one is given, and only the Rust writer can put
/// a net in a class of its own, so native modes are refused. Whether each net
/// is on a pad is checked against the board.
fn net_selection(
    args: &serde_json::Value,
    native_bridge_mode: &str,
) -> Result<Option<NetSelection>, CallToolResult> {
    let list = |field: &str| -> Result<Option<BTreeSet<String>>, CallToolResult> {
        let Some(value) = args.get(field).filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        let items = value
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or_else(|| invalid_arg(field, "must be a nonempty array of net names"))?;
        let mut nets = BTreeSet::new();
        for item in items {
            let net = item
                .as_str()
                .filter(|net| !net.is_empty())
                .ok_or_else(|| invalid_arg(field, "must hold nonempty net names"))?;
            if !nets.insert(net.to_string()) {
                return Err(invalid_arg(field, format!("repeats net '{net}'")));
            }
        }
        Ok(Some(nets))
    };
    let selection = match (list("nets_to_route")?, list("nets_not_to_route")?) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => {
            return Err(invalid_arg(
                "nets_not_to_route",
                "give nets_to_route or nets_not_to_route, not both",
            ));
        }
        (Some(only), None) => ("nets_to_route", Some(only), None),
        (None, Some(except)) => ("nets_not_to_route", None, Some(except)),
    };
    if native_bridge_mode != "disable" {
        return Err(invalid_arg(
            "native_bridge_mode",
            format!(
                "must be 'disable' with {}: only the Rust writer puts a net in a class of its own",
                selection.0
            ),
        ));
    }
    Ok(Some(selection))
}

fn resolve_native_bridge_mode(args: &serde_json::Value) -> Result<&str, CallToolResult> {
    match args.get("native_bridge_mode") {
        None => Ok("disable"),
        Some(value) => value.as_str().ok_or_else(|| {
            invalid_arg(
                "native_bridge_mode",
                "must be 'prefer', 'require', or 'disable'",
            )
        }),
    }
}

fn specctra_export_blocked(message: String, reasons: Vec<String>) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "export_specctra_dsn".into(),
            reasons,
        },
        message,
    )
}

fn specctra_board_result<T>(
    result: Result<BoardBinding<T>, copperpour_ipc::IpcFailure>,
) -> Result<T, CallToolResult> {
    match result {
        Ok(BoardBinding::Bound(value)) => Ok(value),
        Ok(BoardBinding::Unserved { absence, message }) => {
            Err(crate::tools::ipc_unserved_result(absence, &message))
        }
        Err(failure) => Err(specctra_ipc_refusal(failure)),
    }
}

fn specctra_ipc_refusal(failure: copperpour_ipc::IpcFailure) -> CallToolResult {
    if let copperpour_ipc::IpcFailure::Uncertain(_) = &failure {
        return crate::tools::handler_error_result(format!(
            "Could not read the live board for Specctra export: {}",
            read_only_reason(&failure)
        ));
    }
    if let Some((status, message)) = crate::tools::unready_status(&failure) {
        return crate::tools::ipc_unready_result("export_specctra_dsn", status, message);
    }
    crate::tools::ipc_failure_result(failure)
}

/// The failure without the advice on retrying a mutation: every IPC call of the export
/// only reads the board, even KiCad's export job.
fn read_only_reason(failure: &copperpour_ipc::IpcFailure) -> String {
    failure.message().replace(
        copperpour_ipc::client::IpcOutcomeUnknown::MUTATION_RETRY_ADVICE,
        "",
    )
}

fn specctra_input_error(
    board_path: &Path,
    error: anyhow::Error,
    diagnostics: &[String],
) -> CallToolResult {
    use crate::specctra::ExportRefusal;
    let reason = if diagnostics.is_empty() {
        format!("{error:#}")
    } else {
        format!(
            "Rust fallback refused: {error:#}; native bridge: {}",
            diagnostics.join("; ")
        )
    };
    let message = format!("Specctra export refused: {reason}");
    let recovery = match error.downcast_ref::<ExportRefusal>() {
        Some(ExportRefusal::Profile(_)) => {
            "Check the named board feature or net class in KiCad. \
            If the board needs that feature, route it in KiCad instead."
        }
        Some(ExportRefusal::Outline(_)) => {
            "Check the board and footprint Edge.Cuts and the \
            saved Board Setup max_error before retrying."
        }
        Some(ExportRefusal::Project(cause)) if !cause.is::<std::io::Error>() => {
            return crate::tools::malformed_file_refusal(
                &board_path.with_extension("kicad_pro"),
                "Correct the project settings and save before retrying Specctra export",
                reason,
            );
        }
        None if error.is::<crate::specctra::NativeExportOnly>() => {
            return specctra_export_blocked(message, vec![reason]);
        }
        _ => return CallToolResult::error_kind(ToolErrorKind::HandlerError { reason }, message),
    };
    specctra_export_blocked(format!("{message}. {recovery}"), vec![reason])
}

/// A DSN KiCad itself wrote, and the exporter it came from.
struct NativeDsn {
    dsn: String,
    method: &'static str,
    /// The KiCad 10 bridge's process and protocol version.
    bridge: Option<(u32, u32)>,
}

/// KiCad's own DSN of the open board: from the IPC export job of KiCad 11, or from the
/// ActionPlugin bridge of a KiCad that has no such job. The inner `Err` is the refusal
/// of `require`, and the reasons `prefer` reports.
async fn native_specctra_dsn(
    ctx: &ToolContext,
    board_path: &Path,
    output_path: &Path,
) -> anyhow::Result<Result<Result<NativeDsn, (CallToolResult, Vec<String>)>, CallToolResult>> {
    let board = board_path.to_path_buf();
    let output = output_path.to_path_buf();
    let exported = with_bound_board_ipc_classified(ctx, board_path, move |client, document| {
        match ipc_specctra_dsn(client, document, &board, &output) {
            Err(error)
                if copperpour_ipc::client::ApiStatusError::from_error(&error)
                    .is_some_and(copperpour_ipc::client::ApiStatusError::is_unsupported) =>
            {
                Ok(None)
            }
            exported => Ok(Some(
                exported.map_err(copperpour_ipc::IpcFailure::from_error),
            )),
        }
    })
    .await?;
    let blocked = |unavailable: &str, reasons: Vec<String>| {
        let message = format!("{unavailable}: {}", reasons.join("; "));
        (specctra_export_blocked(message, reasons.clone()), reasons)
    };
    Ok(Ok(match specctra_board_result(exported) {
        Err(refusal) => return Ok(Err(refusal)),
        Ok(Some(Ok(dsn))) => Ok(NativeDsn {
            dsn,
            method: "kicad11_native_ipc",
            bridge: None,
        }),
        // KiCad answered every call, so its job or the handling of its file failed.
        Ok(Some(Err(copperpour_ipc::IpcFailure::Rejected {
            message,
            status: None,
        }))) => Err(blocked(
            "KiCad's native Specctra export was required but failed",
            vec![message],
        )),
        Ok(Some(Err(failure))) => {
            let reasons = vec![read_only_reason(&failure)];
            Err((specctra_ipc_refusal(failure), reasons))
        }
        Ok(None) => {
            let attempt = crate::native_specctra_bridge::try_export(board_path).await;
            attempt
                .export
                .map(|native| NativeDsn {
                    dsn: native.dsn,
                    method: "kicad10_native_actionplugin",
                    bridge: Some((native.plugin_pid, native.protocol_version)),
                })
                .ok_or_else(|| {
                    blocked(
                        "KiCad 10 native Specctra bridge was required but unavailable",
                        attempt.diagnostics,
                    )
                })
        }
    }))
}

/// A new directory beside the board, as accessible as any other there. Where that cannot
/// be made, one in the system's temporary directory, which other users can read, so on
/// Unix only its owner may enter it. A KiCad of another user then fails to write the DSN.
fn dsn_directory(board: &Path) -> std::io::Result<tempfile::TempDir> {
    let mut directory = tempfile::Builder::new();
    directory.prefix(".copperpour-dsn-");
    if let Some(parent) = board.parent()
        && let Ok(beside) = directory.tempdir_in(parent)
    {
        return Ok(beside);
    }
    #[cfg(unix)]
    directory.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    directory.tempdir()
}

/// Runs KiCad 11's export job into a new directory beside the board, which KiCad can
/// reach when it cannot see this process's temporary directory. KiCad names the DSN
/// after the file it writes, so the name becomes `output`, as if KiCad had written there.
fn ipc_specctra_dsn(
    client: &copperpour_ipc::client::KiCadIpcClient,
    document: copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    board: &Path,
    output: &Path,
) -> anyhow::Result<String> {
    let directory = dsn_directory(board).context("create a directory for KiCad's DSN")?;
    let path = directory.path().join("board.dsn");
    path.to_str().context("the board's path is not UTF-8")?;
    // Without the `\\?\` prefix a canonical path has on Windows.
    let name = copperpour_sexp::paths::display_path(&path);
    client.export_specctra_dsn_in(document, &name)?;
    let dsn = std::fs::read_to_string(&path).context("read the DSN KiCad exported")?;
    Ok(dsn.replacen(&name, &output.to_string_lossy(), 1))
}

async fn handle_export_specctra_dsn(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let output_path = get_path(args, "output")?;
    let manifest_output_path = args["manifest_output_path"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| default_specctra_manifest_path(&output_path));
    let native_bridge_mode = match resolve_native_bridge_mode(args) {
        Ok(mode) => mode,
        Err(refusal) => return Ok(refusal),
    };

    if !extension_is(&board_path, "kicad_pcb") {
        return Ok(invalid_arg("board", "must have the .kicad_pcb extension"));
    }
    if !extension_is(&output_path, "dsn") {
        return Ok(invalid_arg("output", "must have the .dsn extension"));
    }
    if manifest_output_path.as_os_str().is_empty() {
        return Ok(invalid_arg(
            "manifest_output_path",
            "must be a non-empty path",
        ));
    }
    if output_path == manifest_output_path {
        return Ok(invalid_arg(
            "manifest_output_path",
            "must not name the DSN output path",
        ));
    }
    if !matches!(native_bridge_mode, "prefer" | "require" | "disable") {
        return Ok(invalid_arg(
            "native_bridge_mode",
            "must be 'prefer', 'require', or 'disable'",
        ));
    }
    let net_selection = match net_selection(args, native_bridge_mode) {
        Ok(selection) => selection,
        Err(refusal) => return Ok(refusal),
    };
    let conflicts = existing_export_targets(&[&output_path, &manifest_output_path]);
    if !conflicts.is_empty() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: conflicts.clone(),
            },
            format!(
                "Specctra export is non-destructive; remove or choose new output paths: {}",
                conflicts.join(", ")
            ),
        ));
    }
    let board_path = match board_path.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&board_path),
                format!(
                    "Board not found: {}. Save the board and open it in KiCad before exporting.",
                    board_path.display()
                ),
            ));
        }
        Err(error) => {
            return Err(error).with_context(|| format!("resolve board {}", board_path.display()));
        }
    };
    // Custom rules are not carried in the DSN. A file whose every rule binds
    // only pads, holes or silkscreen that routing never creates needs no
    // router; any other goes to Freerouting from route_specctra_dsn. Either is
    // bound to the manifest by its hash, under the key that says which; a file
    // that does not parse is refused.
    let custom_rules_path = board_path.with_extension("kicad_dru");
    let mut custom_rules = None;
    if custom_rules_path.is_file() {
        let text = match crate::tools::classify_required_file_read(
            std::fs::read_to_string(&custom_rules_path).map_err(copperpour_sexp::SexpError::Io),
            &custom_rules_path,
            "Custom rules file",
            "Save the custom rules as UTF-8 before exporting",
        )
        .with_context(|| format!("read {}", custom_rules_path.display()))?
        {
            Ok(text) => text,
            Err(refusal) => return Ok(refusal),
        };
        let rules_board = match crate::tools::rules_board(&board_path)? {
            Ok(rules_board) => rules_board,
            Err(refusal) => return Ok(refusal),
        };
        let checked = copperpour_tool_api::tools::dru_rules::check_rules(&text, &rules_board);
        if let Some(fault) = checked.faults.first() {
            let reason = format!(
                "{}: {} (the rules file does not parse: {fault})",
                crate::specctra_ses::CUSTOM_RULES_NOT_CARRIED,
                custom_rules_path.display()
            );
            return Ok(specctra_export_blocked(
                format!(
                    "Specctra export refused: {reason}; native export cannot bypass this check. Fix any parse errors first."
                ),
                vec![reason],
            ));
        }
        let key = if super::custom_rules::router_invariant_rules(&text).is_ok() {
            "router_invariant_rules"
        } else {
            "custom_rules_for_router"
        };
        let names: Vec<&str> = checked
            .rules
            .iter()
            .map(|rule| rule.name.as_str())
            .collect();
        custom_rules = Some((
            key,
            json!({
                "rules_sha256": crate::hex::sha256_hex(text.as_bytes()),
                "rules": names,
            }),
        ));
    }
    let board_for_ipc = board_path.clone();
    let export = with_bound_board_ipc_classified(ctx, &board_path, move |client, document| {
        let before = client.save_document_to_string_in(document.clone())?;
        let rules = client.get_effective_routing_rules_in(document.clone())?;
        let after = client.save_document_to_string_in(document)?;
        if before != after {
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::Conflict { paths: vec![board_for_ipc.display().to_string()] },
                "KiCad board changed while routing rules were captured; retry from a stable editor revision"
            )));
        }
        Ok(crate::specctra::prepare_export(&board_for_ipc, &before, &rules)
            .map(|export| (export, before))
            .map_err(|error| specctra_input_error(&board_for_ipc, error, &[])))
    })
    .await?;
    let (mut snapshot, source_snapshot) = match specctra_board_result(export).flatten() {
        Ok(export) => export,
        Err(refusal) => return Ok(refusal),
    };
    if let Some((field, only, except)) = &net_selection
        && let Err(error) = snapshot.select_routed_nets(only.as_ref(), except.as_ref())
    {
        return Ok(invalid_arg(field, format!("{error:#}")));
    }
    let unrouted_nets = snapshot.unrouted_nets().iter().cloned().collect::<Vec<_>>();
    // Preserve the method string shipped with the Rust exporter so existing
    // callers do not break when the optional native path is introduced.
    let mut method = "kicad_ipc_snapshot";
    let mut bridge_pid = None;
    let mut bridge_protocol_version = None;
    let mut bridge_diagnostics = Vec::new();
    let rust_export = |diagnostics: &[String]| {
        snapshot
            .export_rust()
            .map_err(|error| specctra_input_error(&board_path, error, diagnostics))
    };
    let export = if native_bridge_mode == "disable" {
        match rust_export(&[]) {
            Ok(export) => export,
            Err(refusal) => return Ok(refusal),
        }
    } else {
        let native = match native_specctra_dsn(ctx, &board_path, &output_path).await? {
            Ok(Err((refusal, _))) if native_bridge_mode == "require" => return Ok(refusal),
            Ok(Err((_, reasons))) => {
                bridge_diagnostics = reasons;
                None
            }
            Ok(Ok(native)) => Some(native),
            Err(refusal) => return Ok(refusal),
        };
        if let Some(native) = native {
            let stable = with_bound_board_ipc_classified(ctx, &board_path, |client, document| {
                client.save_document_to_string_in(document)
            })
            .await?;
            let stable = match specctra_board_result(stable) {
                Ok(stable) => stable,
                Err(refusal) => return Ok(refusal),
            };
            if stable != source_snapshot {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::Conflict {
                        paths: vec![board_path.display().to_string()],
                    },
                    "KiCad board changed during native Specctra export; retry from a stable editor revision",
                ));
            }
            match snapshot.adopt_native(native.dsn) {
                Ok(adopted) => {
                    method = native.method;
                    (bridge_pid, bridge_protocol_version) = native.bridge.unzip();
                    adopted
                }
                Err(error) if native_bridge_mode == "prefer" => {
                    bridge_diagnostics
                        .push(format!("native DSN semantic validation failed: {error:#}"));
                    match rust_export(&bridge_diagnostics) {
                        Ok(export) => export,
                        Err(refusal) => return Ok(refusal),
                    }
                }
                Err(error) => {
                    let reason = format!("{error:#}");
                    return Ok(specctra_export_blocked(
                        format!(
                            "KiCad native Specctra export was required but its semantic validation failed: {reason}"
                        ),
                        vec![reason],
                    ));
                }
            }
        } else {
            match rust_export(&bridge_diagnostics) {
                Ok(export) => export,
                Err(refusal) => return Ok(refusal),
            }
        }
    };

    // Record the accepted custom rules and the file's hash, so the import
    // refuses a session once the rules file has changed.
    let manifest_text = match &custom_rules {
        Some((key, record)) => {
            let mut manifest: serde_json::Value = serde_json::from_str(&export.manifest)
                .context("parse the routing manifest to record its custom rules")?;
            manifest[*key] = record.clone();
            serde_json::to_string_pretty(&manifest)?
        }
        None => export.manifest.clone(),
    };
    let output_for_write = output_path.clone();
    let manifest_for_write = manifest_output_path.clone();
    let dsn_for_write = export.dsn.clone();
    let manifest_text_for_write = manifest_text;
    task::spawn_blocking(move || {
        write_specctra_export_pair(
            &output_for_write,
            &dsn_for_write,
            &manifest_for_write,
            &manifest_text_for_write,
        )
    })
    .await
    .map_err(|error| anyhow::anyhow!("Specctra output writer panicked: {error}"))??;

    let custom_rules_listed = |listed: &str| match &custom_rules {
        Some((key, record)) if *key == listed => record["rules"].clone(),
        _ => json!([]),
    };
    Ok(CallToolResult::text(
        json!({
            "success": true,
            "method": method,
            "native_bridge_mode": native_bridge_mode,
            "native_bridge_pid": bridge_pid,
            "native_bridge_protocol_version": bridge_protocol_version,
            "native_bridge_diagnostics": bridge_diagnostics,
            "board": board_path,
            "output": output_path,
            "manifest_output_path": manifest_output_path,
            "source_sha256": export.source_sha256,
            "component_count": export.component_count,
            "pad_count": export.pad_count,
            "net_count": export.net_count,
            "routing_class_count": export.class_count,
            "rule_areas_not_exported": export.rule_areas_not_exported,
            "native_keepouts_dropped": export.native_keepouts_dropped,
            "unrouted_nets": unrouted_nets,
            "custom_rules_not_carried": custom_rules_listed("router_invariant_rules"),
            "custom_rules_for_router": custom_rules_listed("custom_rules_for_router"),
            "capabilities": {
                "dsn_export_available": true,
                "ses_import_available": true,
                // The feature that serves `route_specctra_dsn`; `check_freerouting` probes the JAR.
                "freerouting_bridge_available": cfg!(feature = "freerouting"),
                "source_revision_bound": true,
                "supported_profile": "even_layer_both_sides_circle_rect_roundrect_oval_no_existing_routing_zones_as_planes_rule_areas_as_keepouts",
                "copper_layers": export.copper_layer_count,
                "copper_zones": export.copper_zone_count,
                "rule_areas": export.rule_area_count,
                "component_side": export.component_side
            }
        })
        .to_string(),
    ))
}

async fn handle_export_position_file(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;
    let format = args["format"].as_str().unwrap_or("csv");
    let side = args["side"].as_str().unwrap_or("both");
    let units = args["units"].as_str().unwrap_or("mm");

    if let Err((field, reason)) = validate_position_values(format, side, units) {
        return Ok(invalid_arg(field, reason));
    }

    let cli = &ctx.config.kicad_cli;
    cli::export_position_file(cli, &board, &output, format, units, side).await?;

    let mut result = json!({
        "success": true,
        "format": format,
        "side": side,
        "output": output.to_str().unwrap_or("")
    });
    if format != "gerber" {
        result["units"] = json!(units);
    }
    attach_saved_cli_provenance(&mut result, ctx, &board, "positions");
    Ok(CallToolResult::json(&result))
}

async fn handle_export_dxf(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output_dir = get_path(args, "output_dir")?;
    // Required here, unlike `export_pdf`/`export_svg` where it is genuinely
    // optional. An omitted `layers` became an empty vec, and `cli.rs` only
    // passes `--layers` when the list is non-empty — so the flag vanished from
    // the kicad-cli command line and kicad-cli applied its own default layer
    // set. Files appeared in `output_dir` and the tool reported success for an
    // export nobody specified (#218).
    if let Err(refusal) = require_array(args, "layers") {
        return Ok(refusal);
    }
    let input = CliInput {
        path: &board,
        field: "board",
        operation: "export_dxf",
    };
    let layers = match resolve_export_layers(args, &input, None).await? {
        Ok(layers) => layers,
        Err(refusal) => return Ok(refusal),
    };
    let layer_refs: Vec<&str> = layers.names.iter().map(String::as_str).collect();

    let cli = &ctx.config.kicad_cli;
    let files: Vec<String> = cli::export_dxf(cli, &board, &output_dir, &layer_refs)
        .await?
        .iter()
        .filter_map(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    if files.is_empty() {
        anyhow::bail!(
            "DXF export reported success but wrote no file for {}",
            layers.names.join(", ")
        );
    }

    let mut body = json!({
        "success": true,
        "output_dir": output_dir.to_str().unwrap_or(""),
        "files": files
    });
    attach_saved_cli_provenance(&mut body, ctx, &board, "dxf");
    Ok(CallToolResult::json(&body))
}

async fn handle_export_gencad(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;

    let cli = &ctx.config.kicad_cli;
    cli::export_gencad(cli, &board, &output).await?;

    let mut body = json!({
        "success": true,
        "output": output.to_str().unwrap_or("")
    });
    attach_saved_cli_provenance(&mut body, ctx, &board, "gencad");
    Ok(CallToolResult::json(&body))
}

async fn handle_export_ipc2581(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;
    let units = args["units"].as_str().unwrap_or("mm");
    let compress = args["compress"].as_bool().unwrap_or(false);

    let cli = &ctx.config.kicad_cli;
    cli::export_ipc2581(cli, &board, &output, units, compress).await?;

    let mut body = json!({
        "success": true,
        "units": units,
        "compressed": compress,
        "output": output.to_str().unwrap_or("")
    });
    attach_saved_cli_provenance(&mut body, ctx, &board, "ipc2581");
    Ok(CallToolResult::json(&body))
}

async fn handle_export_odb(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;
    let units = args["units"].as_str().unwrap_or("mm");
    let compression = args["compression"].as_str().unwrap_or("zip");

    let cli = &ctx.config.kicad_cli;
    cli::export_odb(cli, &board, &output, units, compression).await?;

    let mut body = json!({
        "success": true,
        "units": units,
        "compression": compression,
        "output": output.to_str().unwrap_or("")
    });
    attach_saved_cli_provenance(&mut body, ctx, &board, "odb");
    Ok(CallToolResult::json(&body))
}

async fn handle_refill_zones(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    match super::drc::refill(ctx, &board).await? {
        Ok(()) => Ok(CallToolResult::text(
            serde_json::to_string(&json!({
                "success": true,
                "method": "ipc",
                "zones_refilled": true,
                "saved": false,
                "board": board.to_str().unwrap_or("")
            }))
            .unwrap(),
        )),
        Err(error) => Ok(error),
    }
}

async fn handle_get_drc_violations(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    super::drc::serve(ctx, args, super::drc::DrcPresentation::ViolationList).await
}

#[cfg(test)]
mod new_export_format_tests {
    //! Tests for `export_dxf`/`export_gencad`/`export_ipc2581`/`export_odb`.
    //!
    //! These handlers shell out to `kicad-cli`, which isn't available in CI.
    //! Most tests cover what's reachable without it: argument validation
    //! (missing required args fail before ever touching `kicad-cli`) and that a
    //! missing/unconfigured `kicad-cli` binary produces a clean error instead
    //! of a panic. The DXF output tests use a stand-in script for `kicad-cli`.

    use super::*;

    use copperpour_tool_api::test_support::test_ctx;

    #[test]
    fn specctra_manifest_defaults_beside_dsn() {
        assert_eq!(
            default_specctra_manifest_path(Path::new("build/clock.dsn")),
            PathBuf::from("build/clock.dsn.copperpour.json")
        );
    }

    /// `nets_to_route` and `nets_not_to_route` are read as sets of names, at
    /// most one of them, and only for the Rust writer (#1654). The served
    /// schema refuses an empty list or name first; a direct call meets these.
    #[test]
    fn net_selection_arguments_are_checked_before_the_board_is_read() {
        let refused = |args: serde_json::Value, mode: &str| {
            let result = net_selection(&args, mode).unwrap_err();
            let text = match result.content.first() {
                Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
                other => panic!("expected text error, got {other:?}"),
            };
            let error: serde_json::Value = serde_json::from_str(&text).unwrap();
            (
                error["error"]["field"].as_str().unwrap().to_string(),
                error["error"]["reason"].as_str().unwrap().to_string(),
            )
        };
        assert_eq!(net_selection(&json!({}), "prefer").unwrap(), None);
        assert_eq!(
            net_selection(&json!({ "nets_to_route": null }), "disable").unwrap(),
            None
        );
        assert_eq!(
            net_selection(&json!({ "nets_to_route": ["VCC", "SDA"] }), "disable").unwrap(),
            Some((
                "nets_to_route",
                Some(["SDA".to_string(), "VCC".to_string()].into()),
                None
            ))
        );
        assert_eq!(
            net_selection(&json!({ "nets_not_to_route": ["GND"] }), "disable").unwrap(),
            Some(("nets_not_to_route", None, Some(["GND".to_string()].into())))
        );
        for (args, mode, field, reason) in [
            (
                json!({ "nets_to_route": [] }),
                "disable",
                "nets_to_route",
                "nonempty array",
            ),
            (
                json!({ "nets_to_route": "GND" }),
                "disable",
                "nets_to_route",
                "nonempty array",
            ),
            (
                json!({ "nets_not_to_route": [""] }),
                "disable",
                "nets_not_to_route",
                "nonempty net names",
            ),
            (
                json!({ "nets_not_to_route": [7] }),
                "disable",
                "nets_not_to_route",
                "nonempty net names",
            ),
            (
                json!({ "nets_to_route": ["A", "A"] }),
                "disable",
                "nets_to_route",
                "repeats net 'A'",
            ),
            (
                json!({ "nets_to_route": ["A"], "nets_not_to_route": ["B"] }),
                "disable",
                "nets_not_to_route",
                "not both",
            ),
            (
                json!({ "nets_to_route": ["A"] }),
                "prefer",
                "native_bridge_mode",
                "only the Rust writer",
            ),
        ] {
            let (got_field, got_reason) = refused(args.clone(), mode);
            assert_eq!(got_field, field, "{args}");
            assert!(got_reason.contains(reason), "{args}: {got_reason}");
        }
    }

    #[test]
    fn rust_specctra_export_is_the_default_path() {
        assert_eq!(resolve_native_bridge_mode(&json!({})).unwrap(), "disable");
        assert_eq!(
            resolve_native_bridge_mode(&json!({ "native_bridge_mode": "prefer" })).unwrap(),
            "prefer"
        );
    }

    #[test]
    fn specctra_pair_writer_removes_partial_dsn_if_manifest_creation_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dsn = dir.path().join("board.dsn");
        let manifest = dir.path().join("board.dsn.copperpour.json");
        std::fs::write(&manifest, "owned by another process").expect("seed conflict");

        let error = write_specctra_export_pair(&dsn, "(pcb board)", &manifest, "{}")
            .expect_err("existing manifest must be preserved");

        assert!(error.to_string().contains("create manifest"));
        assert!(!dsn.exists(), "a failed pair must not leave a DSN behind");
        assert_eq!(
            std::fs::read_to_string(manifest).unwrap(),
            "owned by another process"
        );
    }

    #[tokio::test]
    async fn specctra_export_reports_existing_output_as_structured_conflict() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        let output = dir.path().join("board.dsn");
        std::fs::write(&board, "(kicad_pcb)").expect("board fixture");
        std::fs::write(&output, "do not replace").expect("seed conflict");

        let result =
            handle_export_specctra_dsn(&json!({ "board": board, "output": output }), &test_ctx())
                .await
                .expect("conflict is an MCP result");

        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("conflict")
        );
        assert_eq!(std::fs::read_to_string(output).unwrap(), "do not replace");
    }

    #[tokio::test]
    async fn specctra_export_refuses_custom_rule_file_before_ipc() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        let rules = dir.path().join("board.kicad_dru");
        let output = dir.path().join("board.dsn");
        std::fs::write(&board, "(kicad_pcb)").expect("board fixture");
        std::fs::write(&rules, "(rule custom)").expect("custom rules fixture");

        let result =
            handle_export_specctra_dsn(&json!({ "board": board, "output": output }), &test_ctx())
                .await
                .expect("unsupported profile is an MCP result");

        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("plan_blocked")
        );
        assert!(!output.exists());
        let text = match result.content.first().unwrap() {
            crate::mcp::protocol::ToolContent::Text { text } => text,
            _ => panic!("expected text result"),
        };
        let body: serde_json::Value = serde_json::from_str(text).expect("structured error json");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], "export_specctra_dsn", "{body}");
        assert!(
            text.contains(
                "custom DRC rules are not carried to the router, so Copperpour cannot vouch \
                 for routes against them"
            ),
            "{text}"
        );
        assert!(text.contains("the rules file does not parse"), "{text}");
        assert!(text.contains("Fix any parse errors first"), "{text}");
    }

    /// A net chain constraint parses beside a KiCad 11 board alone; beside a
    /// KiCad 10 one the export is refused, as for any fault.
    #[tokio::test]
    async fn export_specctra_dsn_reads_net_chain_rules_by_the_board_format() {
        for (fixture, faulted) in [
            ("specctra_two_resistors.kicad_pcb", true),
            ("net_chains_kicad11.kicad_pcb", false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::copy(
                copperpour_tool_api::test_support::core_fixture(fixture),
                &board,
            )
            .unwrap();
            std::fs::write(
                dir.path().join("board.kicad_dru"),
                "(version 1)\n(rule \"chain\" (constraint net_chain_length (max 50mm)))\n",
            )
            .unwrap();
            let output = dir.path().join("board.dsn");
            let outcome = handle_export_specctra_dsn(
                &json!({ "board": board, "output": output }),
                &test_ctx(),
            )
            .await;
            // With no KiCad to export from, the other board fails later.
            let text = format!("{outcome:?}");
            assert_eq!(
                text.contains("the rules file does not parse"),
                faulted,
                "{fixture}: {text}"
            );
        }
    }

    /// KiCad 11's `hole_aspect_ratio` and `microvia_stack_depth` parse beside a
    /// KiCad 11 board alone; beside a KiCad 10 one the export is refused.
    #[tokio::test]
    async fn export_specctra_dsn_reads_hole_and_stack_rules_by_the_board_format() {
        for kind in ["hole_aspect_ratio", "microvia_stack_depth"] {
            for (fixture, faulted) in [
                ("specctra_two_resistors.kicad_pcb", true),
                ("via_stacks_kicad11.kicad_pcb", false),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("board.kicad_pcb");
                std::fs::copy(
                    copperpour_tool_api::test_support::core_fixture(fixture),
                    &board,
                )
                .unwrap();
                std::fs::write(
                    dir.path().join("board.kicad_dru"),
                    format!("(version 1)\n(rule \"vias\" (constraint {kind} (max 2)))\n"),
                )
                .unwrap();
                let output = dir.path().join("board.dsn");
                let outcome = handle_export_specctra_dsn(
                    &json!({ "board": board, "output": output }),
                    &test_ctx(),
                )
                .await;
                let text = format!("{outcome:?}");
                assert_eq!(
                    text.contains("the rules file does not parse"),
                    faulted,
                    "{kind} @ {fixture}: {text}"
                );
            }
        }
    }

    const DXF_BOARD: &str =
        "(kicad_pcb (layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal) (25 \"Edge.Cuts\" user)))";

    #[tokio::test]
    async fn export_dxf_missing_board_returns_error() {
        let ctx = test_ctx();
        let args = json!({ "output_dir": "out", "layers": ["Edge.Cuts"] });
        assert!(handle_export_dxf(&args, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn export_dxf_fails_gracefully_without_kicad_cli() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, DXF_BOARD).unwrap();
        let args = json!({
            "board": board,
            "output_dir": dir.path().join("out").to_str().unwrap(),
            "layers": ["Edge.Cuts", "F.Cu"]
        });
        // kicad_cli is "" in test_ctx, so spawning must fail — but as a
        // returned error, not a panic.
        assert!(handle_export_dxf(&args, &ctx).await.is_err());
    }

    /// A reused `output_dir` keeps an earlier run's file; only this run's file
    /// is reported (#1309).
    #[tokio::test]
    async fn export_dxf_reports_only_files_from_this_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let output_dir = dir.path().join("dxf");
        std::fs::create_dir_all(&output_dir).unwrap();
        std::fs::write(output_dir.join("board-F_Cu.dxf"), "0\nEOF\n").unwrap();
        std::fs::write(dir.path().join("board.kicad_pcb"), DXF_BOARD).unwrap();
        // Arguments: pcb export dxf --output <dir> --layers B.Cu --mode-multi <board>
        let cli = crate::tools::cli::test_support::write_script(
            dir.path(),
            "fake-kicad-cli",
            "#!/bin/sh\nprintf '0\\nEOF\\n' > \"$5/board-B_Cu.dxf\"\n",
            "@echo off\r\necho EOF>\"%~5\\board-B_Cu.dxf\"\r\n",
        );
        let mut ctx = test_ctx();
        ctx.config.kicad_cli = cli.to_string_lossy().into_owned();
        let args = json!({
            "board": dir.path().join("board.kicad_pcb"),
            "output_dir": output_dir,
            "layers": ["B.Cu"]
        });

        let result = handle_export_dxf(&args, &ctx).await.expect("export runs");

        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text result");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["files"], json!(["board-B_Cu.dxf"]), "{body}");
        assert!(output_dir.join("board-B_Cu.dxf").is_file());
        assert!(output_dir.join("board-F_Cu.dxf").is_file());
    }

    /// The board has every requested layer, so nothing explains a run that
    /// writes no file.
    #[tokio::test]
    async fn export_dxf_with_no_file_written_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, DXF_BOARD).unwrap();
        let mut ctx = test_ctx();
        ctx.config.kicad_cli = crate::tools::cli::test_support::noop_cli(dir.path())
            .to_string_lossy()
            .into_owned();
        let args = json!({
            "board": board,
            "output_dir": dir.path().join("dxf"),
            "layers": ["F.Cu", "Edge.Cuts"]
        });

        let error = handle_export_dxf(&args, &ctx).await.unwrap_err();

        assert_eq!(
            error.to_string(),
            "DXF export reported success but wrote no file for F.Cu, Edge.Cuts"
        );
    }

    #[tokio::test]
    async fn export_gencad_missing_output_returns_error() {
        let ctx = test_ctx();
        let args = json!({ "board": "board.kicad_pcb" });
        assert!(handle_export_gencad(&args, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn export_gencad_fails_gracefully_without_kicad_cli() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let args = json!({
            "board": dir.path().join("board.kicad_pcb").to_str().unwrap(),
            "output": dir.path().join("board.cad").to_str().unwrap()
        });
        assert!(handle_export_gencad(&args, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn export_ipc2581_missing_board_returns_error() {
        let ctx = test_ctx();
        let args = json!({ "output": "board.xml" });
        assert!(handle_export_ipc2581(&args, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn export_ipc2581_fails_gracefully_without_kicad_cli() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let args = json!({
            "board": dir.path().join("board.kicad_pcb").to_str().unwrap(),
            "output": dir.path().join("board.xml").to_str().unwrap(),
            "units": "mm",
            "compress": true
        });
        assert!(handle_export_ipc2581(&args, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn export_odb_missing_output_returns_error() {
        let ctx = test_ctx();
        let args = json!({ "board": "board.kicad_pcb" });
        assert!(handle_export_odb(&args, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn export_odb_fails_gracefully_without_kicad_cli() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let args = json!({
            "board": dir.path().join("board.kicad_pcb").to_str().unwrap(),
            "output": dir.path().join("board_odb.zip").to_str().unwrap(),
            "units": "mm",
            "compression": "zip"
        });
        assert!(handle_export_odb(&args, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn export_bom_rejects_a_format_kicad_cannot_produce() {
        let ctx = test_ctx();
        let result = handle_export_bom(
            &json!({
                "schematic": "/tmp/design.kicad_sch",
                "output": "/tmp/bom.xlsx",
                "format": "xlsx"
            }),
            &ctx,
        )
        .await
        .expect("validation does not spawn kicad-cli");

        assert!(result.is_error);
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
            other => panic!("expected text error, got {other:?}"),
        };
        let error: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(error["error"]["field"], "format");
    }

    /// The root's BOM is the whole project's, so it is not written as the
    /// sheet's (#1759).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_child_sheet_bom_or_netlist_is_refused_naming_the_root() {
        use copperpour_tool_api::test_support::{kicad_11_cli, nested_pages_project, result_json};
        let directory = tempfile::tempdir().unwrap();
        let project = nested_pages_project(directory.path());
        let mut ctx = test_ctx();
        ctx.config.kicad_cli = kicad_11_cli(&project).display().to_string();
        let bank = project.join("bank.kicad_sch");
        let output = project.join("bank.out");

        let bom = json!({ "schematic": bank, "output": output });
        let netlist = json!({ "board": bank, "output": output });
        for (field, result) in [
            ("schematic", handle_export_bom(&bom, &ctx).await),
            ("board", handle_export_netlist(&netlist, &ctx).await),
        ] {
            let body = result_json(&result.unwrap());
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .unwrap()
                    .contains("nested_pages.kicad_sch"),
                "{body}"
            );
            assert!(!output.exists());
        }
    }
}

/// `export_dxf` declares `layers` required and defaulted it to an empty list.
/// `cli.rs` only passes `--layers` when the list is non-empty, so the flag
/// vanished from the kicad-cli command line entirely and kicad-cli applied its
/// own default layer set — a different export than the one asked for, reported
/// as success (#218).
///
/// `export_pdf` and `export_svg` share the same reading code but declare
/// `layers` optional, and must keep accepting its absence.
#[cfg(test)]
mod required_layers_tests {
    use super::*;

    use serde_json::json;

    use copperpour_tool_api::test_support::test_ctx_arc as ctx;

    fn schema_requires(tool_name: &str, key: &str) -> bool {
        tools()
            .into_iter()
            .find(|t| t.name == tool_name)
            .unwrap_or_else(|| panic!("{tool_name} is registered"))
            .input_schema["required"]
            .as_array()
            .map(|r| r.iter().any(|v| v.as_str() == Some(key)))
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn export_dxf_refuses_a_missing_layers_argument() {
        assert!(schema_requires("export_dxf", "layers"));
        let dir = tempfile::tempdir().unwrap();
        let def = tools()
            .into_iter()
            .find(|t| t.name == "export_dxf")
            .expect("registered");
        let result = (def.handler)(
            &json!({
                "board": dir.path().join("b.kicad_pcb").display().to_string(),
                "output_dir": dir.path().join("out").display().to_string(),
            }),
            ctx(),
        )
        .await
        .expect("no anyhow");

        assert!(result.is_error);
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text, got {other:?}"),
        };
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(parsed["error"]["kind"], "invalid_argument");
        assert_eq!(parsed["error"]["field"], "layers");
        assert!(
            !dir.path().join("out").exists(),
            "a refused export must not create its output directory"
        );
    }

    /// The neighbouring exporters read `layers` the same way but do not require
    /// it. Requiring it there would break every caller that omits it today.
    #[test]
    fn export_pdf_and_svg_keep_layers_optional() {
        for tool_name in ["export_pdf", "export_svg", "export_gerber"] {
            assert!(
                !schema_requires(tool_name, "layers"),
                "{tool_name} must keep `layers` optional"
            );
        }
    }
}

#[cfg(test)]
mod fabrication_option_tests {
    use super::*;

    use serde_json::json;

    use copperpour_tool_api::test_support::test_ctx as ctx;

    #[test]
    fn default_gerbers_include_only_manufacturing_layers() {
        // KiCad 9 output from the IPC test fixture, including the real layer
        // table order and every documentation-only layer this filter excludes.
        let board = include_str!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb");
        assert_eq!(
            standard_gerber_layers(board).unwrap(),
            [
                "F.Cu",
                "B.Cu",
                "F.SilkS",
                "B.SilkS",
                "F.Mask",
                "B.Mask",
                "Edge.Cuts"
            ]
        );
    }

    #[test]
    fn public_schemas_describe_the_options_that_reach_kicad() {
        let gerber = tools()
            .into_iter()
            .find(|tool| tool.name == "export_gerber")
            .unwrap();
        assert!(
            gerber.input_schema["properties"]["layers"]["description"]
                .as_str()
                .unwrap()
                .contains("auto-select")
        );

        let position = tools()
            .into_iter()
            .find(|tool| tool.name == "export_position_file")
            .unwrap();
        assert_eq!(
            position.input_schema["properties"]["units"]["enum"],
            json!(["mm", "in"])
        );
        assert_eq!(
            position.input_schema["properties"]["side"]["enum"],
            json!(["front", "back", "both"])
        );
        assert!(position.description.contains("exclude_from_pos_files"));
    }

    #[tokio::test]
    async fn impossible_gerber_side_is_rejected_before_running_kicad() {
        let result = handle_export_position_file(
            &json!({
                "board": "/tmp/board.kicad_pcb",
                "output": "/tmp/positions.gbr",
                "format": "gerber",
                "side": "both",
                "units": "mm"
            }),
            &ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
            other => panic!("expected text error, got {other:?}"),
        };
        let error: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(error["error"]["field"], "side");
    }

    #[test]
    fn malformed_layer_items_name_their_index() {
        let error = optional_string_array(&json!({ "layers": ["F.Cu", 7] }), "layers")
            .expect_err("numeric layer must be rejected");
        let text = match error.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
            other => panic!("expected text error, got {other:?}"),
        };
        let error: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(error["error"]["field"], "layers[1]");
    }
}

/// `export_pdf` and `export_svg` documented an omitted `layers` as "all
/// visible layers", but sent no `--layers` at all, and `kicad-cli` refuses
/// that with "At least one layer must be specified" (#465).
#[cfg(test)]
mod default_plot_layers_tests {
    use super::*;

    use crate::tools::ServerConfig;
    use serde_json::{Value, json};

    /// The promised front view, bottom layer first; restated here rather than
    /// read from the code. `kicad-cli` 10.0.6 plots this fixture with these
    /// layers; the inner, back and documentation layers it declares stay off.
    const PROMISED: [&str; 4] = ["F.Cu", "F.Mask", "F.SilkS", "Edge.Cuts"];

    #[test]
    fn the_default_is_the_front_view_of_a_kicad_board() {
        let board = include_str!(
            "../../../copperpour-core/tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"
        );
        assert_eq!(front_view_layers(board).unwrap(), PROMISED);
    }

    /// Calls `tool` through the served dispatch with a fake `kicad-cli` that
    /// records its command line and writes the file named by `--output`.
    async fn export(tool: &str, layers: Option<Value>) -> (Value, String) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../copperpour-core/tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"
            ),
            &board,
        )
        .unwrap();
        let recorded = dir.path().join("argv.txt");
        let cli = cli::test_support::write_script(
            dir.path(),
            "fake-kicad-cli",
            &format!(
                "#!/bin/sh\nprintf '%s ' \"$@\" > '{}'\n\
                 while [ $# -gt 0 ]; do [ \"$1\" = --output ] && printf x > \"$2\"; shift; done\n",
                recorded.display()
            ),
            &format!(
                "@echo off\r\necho %* > \"{}\"\r\n\
                 :next\r\nif \"%~1\"==\"--output\" (echo x> \"%~2\")\r\n\
                 shift\r\nif not \"%~1\"==\"\" goto next\r\nexit /b 0\r\n",
                recorded.display()
            ),
        );
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: cli.display().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let mut args = json!({
            "board": board.display().to_string(),
            "output": dir.path().join(tool.replace("export_", "out.")).display().to_string(),
        });
        if let Some(layers) = layers {
            args["layers"] = layers;
        }
        let result = handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 465, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}))
            .await
            .unwrap()
            .result
            .unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_ne!(result["isError"], true, "{tool}: {text}");
        let body = serde_json::from_str(text).unwrap();
        // Windows quotes batch-file arguments that hold a comma.
        let argv = std::fs::read_to_string(&recorded).unwrap().replace('"', "");
        (body, argv)
    }

    #[tokio::test]
    async fn an_omitted_or_empty_layer_list_plots_the_front_view() {
        for tool in ["export_pdf", "export_svg"] {
            for layers in [None, Some(json!([]))] {
                let (body, argv) = export(tool, layers.clone()).await;
                assert!(
                    argv.contains("--layers F.Cu,F.Mask,F.SilkS,Edge.Cuts"),
                    "{tool} {layers:?}: {argv}"
                );
                assert_eq!(body["layers"], json!(PROMISED), "{tool} {layers:?}");
            }
        }
    }

    #[tokio::test]
    async fn an_explicit_layer_list_is_plotted_as_given() {
        for tool in ["export_pdf", "export_svg"] {
            let (body, argv) = export(tool, Some(json!(["B.Cu", "Edge.Cuts"]))).await;
            assert!(argv.contains("--layers B.Cu,Edge.Cuts"), "{tool}: {argv}");
            assert_eq!(body["layers"], json!(["B.Cu", "Edge.Cuts"]), "{tool}");
        }
    }

    /// The default reads the board before `kicad-cli` runs, so a board that
    /// is not there must still be named in the error.
    #[tokio::test]
    async fn a_missing_board_is_named_when_the_default_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("missing.kicad_pcb");
        let ctx = ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = handle_export_single_page(
            &json!({
                "board": board.display().to_string(),
                "output": dir.path().join("out.svg").display().to_string(),
            }),
            &ctx,
            SinglePagePlot::Svg,
        )
        .await
        .expect("a missing board is a refusal");
        assert!(result.is_error);
        let body = copperpour_tool_api::test_support::result_json(&result);
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(body["error"]["path"], board.display().to_string(), "{body}");
    }
}

/// `export_specctra_dsn` served end to end against a KiCad holding a board of
/// stock footprints, every pad of which is a rounded rectangle (#790).
#[cfg(test)]
mod specctra_roundrect_served_tests {

    use crate::tools::ServerConfig;
    use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override;
    use copperpour_ipc::builders::pack_any;
    use copperpour_ipc::proto::kiapi;
    use prost::Message;
    use serde_json::{Value, json};

    const STOCK_ROUNDRECT: &str =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.kicad_pcb");

    const STOCK_ROUNDRECT_NATIVE_11: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.native-kicad-11.dsn"
    );

    /// KiCad's default netclass: 0.2 mm track and clearance, 0.6/0.3 mm via.
    fn default_class() -> kiapi::common::project::NetClass {
        let size = |nm| kiapi::common::types::Vector2 { x_nm: nm, y_nm: nm };
        kiapi::common::project::NetClass {
            name: "Default".to_string(),
            board: Some(kiapi::common::project::NetClassBoardSettings {
                clearance: Some(kiapi::common::types::Distance { value_nm: 200_000 }),
                track_width: Some(kiapi::common::types::Distance { value_nm: 200_000 }),
                via_stack: Some(kiapi::board::types::PadStack {
                    drill: Some(kiapi::board::types::DrillProperties {
                        diameter: Some(size(300_000)),
                        ..Default::default()
                    }),
                    copper_layers: vec![kiapi::board::types::PadStackLayer {
                        size: Some(size(600_000)),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// `export_specctra_dsn` served over a mock KiCad holding `source`, every
    /// net in KiCad's default netclass. The mock is KiCad 11 when it has a `native_dsn` to
    /// export, else KiCad 10.
    async fn call_export(
        file_name: &str,
        source: &'static str,
        nets: &'static [&'static str],
        native_bridge_mode: Option<&str>,
        native_dsn: Option<&'static str>,
    ) -> (tempfile::TempDir, Value) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().canonicalize().unwrap().join(file_name);
        std::fs::write(&board, source).unwrap();
        let output = dir.path().join("board.dsn");
        let export_job = move |command: &prost_types::Any| {
            if !command.type_url.ends_with("RunBoardJobExportSpecctraDsn") {
                return None;
            }
            let Some(dsn) = native_dsn else {
                return Some(kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: kiapi::common::ApiStatusCode::AsUnhandled as i32,
                        error_message: "no handler".into(),
                    }),
                    ..Default::default()
                });
            };
            let request =
                kiapi::board::jobs::RunBoardJobExportSpecctraDsn::decode(command.value.as_slice());
            let output = request.unwrap().job_settings.unwrap().output_path;
            assert!(!output.starts_with(r"\\?\"), "{output}");
            let name = format!("(pcb \"{output}\"");
            std::fs::write(&output, dsn.replacen("(pcb board.dsn", &name, 1)).unwrap();
            let done = kiapi::common::types::RunJobResponse {
                status: kiapi::common::types::JobStatus::JsSuccess as i32,
                ..Default::default()
            };
            Some(kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsOk as i32,
                    ..Default::default()
                }),
                message: Some(pack_any(&done, "kiapi.common.types.RunJobResponse")),
                ..Default::default()
            })
        };
        let respond = move |command: &prost_types::Any| {
            let name = command.type_url.rsplit('.').next().unwrap();
            Some(match name {
                "SaveDocumentToString" => pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: source.to_string(),
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ),
                "GetNets" => pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: (1..)
                            .zip(nets.iter().copied())
                            .map(|(code, net)| copperpour_ipc::builders::net(net, code))
                            .collect(),
                    },
                    "kiapi.board.commands.NetsResponse",
                ),
                "GetNetClassForNets" => pack_any(
                    &kiapi::board::commands::NetClassForNetsResponse {
                        classes: nets
                            .iter()
                            .map(|net| (net.to_string(), default_class()))
                            .collect(),
                    },
                    "kiapi.board.commands.NetClassForNetsResponse",
                ),
                _ => return None,
            })
        };
        let server =
            spawn_kicad_holding_board_with_reply_override(&board, vec![], export_job, respond);
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let mut arguments = json!({"board": board, "output": output});
        if let Some(mode) = native_bridge_mode {
            arguments["native_bridge_mode"] = json!(mode);
        }
        let result = handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 790, "method": "tools/call",
                "params": {"name": "export_specctra_dsn", "arguments": arguments}}))
            .await
            .unwrap()
            .result
            .unwrap();
        (dir, result)
    }

    async fn served_export(
        file_name: &str,
        source: &'static str,
        nets: &'static [&'static str],
    ) -> (tempfile::TempDir, Value, String) {
        let (dir, result) = call_export(file_name, source, nets, None, None).await;
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], false, "{text}");
        let body: Value = serde_json::from_str(text).unwrap();
        let dsn = std::fs::read_to_string(dir.path().join("board.dsn")).unwrap();
        (dir, body, dsn)
    }

    /// Beside the board KiCad gets a folder like any other, and elsewhere a private one.
    #[cfg(unix)]
    #[test]
    fn only_a_dsn_directory_away_from_the_board_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
        let project = tempfile::tempdir().unwrap();
        let ordinary = project.path().join("ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let beside = super::dsn_directory(&project.path().join("board.kicad_pcb")).unwrap();
        assert_eq!(beside.path().parent(), Some(project.path()));
        assert_eq!(mode(beside.path()), mode(&ordinary));

        let board = project.path().join("missing").join("board.kicad_pcb");
        let elsewhere = super::dsn_directory(&board).unwrap();
        assert_eq!(
            elsewhere.path().parent(),
            Some(std::env::temp_dir().as_path())
        );
        assert_eq!(mode(elsewhere.path()), 0o700);
    }

    /// On every platform and in a build without the bridge.
    #[tokio::test]
    async fn served_kicad_11_export_gives_kicad_an_ordinary_path() {
        let (dir, result) = call_export(
            "specctra_stock_roundrect.kicad_pcb",
            STOCK_ROUNDRECT,
            &["GND", "SIG", "VCC"],
            Some("require"),
            Some(STOCK_ROUNDRECT_NATIVE_11),
        )
        .await;
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], false, "{text}");
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["method"], "kicad11_native_ipc");
        let output = dir.path().join("board.dsn");
        let dsn = std::fs::read_to_string(&output).unwrap();
        let name = format!("(pcb \"{}\"", output.display());
        assert!(dsn.starts_with(&name), "{}", dsn.lines().next().unwrap());
    }

    #[cfg(not(feature = "native-bridge"))]
    #[tokio::test]
    async fn served_required_native_export_without_bridge_writes_no_outputs() {
        let (dir, result) = call_export(
            "specctra_stock_roundrect.kicad_pcb",
            STOCK_ROUNDRECT,
            &["GND", "SIG", "VCC"],
            Some("require"),
            None,
        )
        .await;
        assert_eq!(result["isError"], true, "{result}");
        let body: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let reason = crate::native_specctra_bridge::NOT_IN_THIS_BUILD;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], "export_specctra_dsn", "{body}");
        assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
        assert!(!dir.path().join("board.dsn").exists());
        assert!(!dir.path().join("board.dsn.copperpour.json").exists());
    }

    #[tokio::test]
    async fn served_export_writes_stock_roundrect_pads_as_polygons() {
        let (dir, body, dsn) = served_export(
            "specctra_stock_roundrect.kicad_pcb",
            STOCK_ROUNDRECT,
            &["GND", "SIG", "VCC"],
        )
        .await;
        assert_eq!(body["method"], "kicad_ipc_snapshot");
        assert_eq!(body["pad_count"], 6);
        assert_eq!(
            body["capabilities"]["supported_profile"],
            "even_layer_both_sides_circle_rect_roundrect_oval_no_existing_routing_zones_as_planes_rule_areas_as_keepouts"
        );
        assert_eq!(body["capabilities"]["copper_layers"], 2);
        assert_eq!(body["capabilities"]["component_side"], "front");
        assert_eq!(body["capabilities"]["copper_zones"], 0);
        assert_eq!(body["capabilities"]["rule_areas"], 0);
        assert_eq!(dsn.matches("(polygon F.Cu 0").count(), 3, "{dsn}");
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("board.dsn.copperpour.json")).unwrap(),
        )
        .unwrap();
        let radii = manifest["padstacks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|padstack| padstack["purpose"] == "pad")
            .map(|padstack| padstack["corner_radius_um"].as_i64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(radii, [135, 200, 225]);
    }

    /// `capabilities` names the later steps of the round trip this build serves.
    #[tokio::test]
    async fn served_export_reports_the_round_trip_tools_of_this_build() {
        let (_dir, body, _dsn) = served_export(
            "specctra_stock_roundrect.kicad_pcb",
            STOCK_ROUNDRECT,
            &["GND", "SIG", "VCC"],
        )
        .await;
        let tools: Vec<crate::tools::ToolDef> = crate::tools::autorouting::tools();
        for (key, tool) in [
            ("ses_import_available", "apply_specctra_ses"),
            ("freerouting_bridge_available", "route_specctra_dsn"),
        ] {
            let served = tools.iter().any(|def| def.name == tool);
            assert_eq!(body["capabilities"][key], served, "{key}: {body}");
        }
    }

    /// The response's copper layer count is the board's (#430).
    #[tokio::test]
    async fn served_export_reports_the_boards_copper_layers() {
        let (_dir, body, dsn) = served_export(
            "specctra_four_layers.kicad_pcb",
            include_str!("../../../copperpour-core/tests/fixtures/specctra_four_layers.kicad_pcb"),
            &["GND", "VCC"],
        )
        .await;
        assert_eq!(body["capabilities"]["copper_layers"], 4);
        assert_eq!(body["pad_count"], 6);
        assert!(dsn.contains("(layer In2.Cu"), "{dsn}");
    }

    /// The response's zone count is the board's, each zone a plane per
    /// copper layer it covers (#430).
    #[tokio::test]
    async fn served_export_reports_the_boards_copper_zones() {
        let (_dir, body, dsn) = served_export(
            "specctra_zones.kicad_pcb",
            include_str!("../../../copperpour-core/tests/fixtures/specctra_zones.kicad_pcb"),
            &["GND", "VCC"],
        )
        .await;
        assert_eq!(body["capabilities"]["copper_zones"], 3, "{body}");
        assert_eq!(body["capabilities"]["rule_areas"], 0, "{body}");
        assert_eq!(dsn.matches("(plane GND\n").count(), 3, "{dsn}");
        assert_eq!(dsn.matches("(plane VCC\n").count(), 1, "{dsn}");
        assert!(dsn.contains("(polygon In2.Cu 0 81000 -31000"), "{dsn}");
    }

    /// The response's rule-area count is the board's, each rule area a keep-out
    /// per copper layer it covers (#81).
    #[tokio::test]
    async fn served_export_reports_the_boards_rule_areas() {
        let (_dir, body, dsn) = served_export(
            "specctra_rule_areas.kicad_pcb",
            include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.kicad_pcb"),
            &["GND", "VCC"],
        )
        .await;
        assert_eq!(body["capabilities"]["rule_areas"], 3, "{body}");
        assert_eq!(dsn.matches("(keepout \"\"").count(), 2, "{dsn}");
        assert_eq!(dsn.matches("(wire_keepout \"\"").count(), 1, "{dsn}");
        assert_eq!(dsn.matches("(via_keepout \"\"").count(), 2, "{dsn}");
    }

    /// The response says which sides the footprints are on, and a bottom
    /// footprint is placed `back` (#430).
    #[tokio::test]
    async fn served_export_reports_bottom_side_footprints() {
        let (_dir, body, dsn) = served_export(
            "specctra_bottom_side.kicad_pcb",
            include_str!("../../../copperpour-core/tests/fixtures/specctra_bottom_side.kicad_pcb"),
            &["GND", "VCC"],
        )
        .await;
        assert_eq!(body["capabilities"]["component_side"], "both", "{body}");
        assert!(dsn.contains("(place U1 112000 -56000 back 330)"), "{dsn}");
    }
}

/// `export_specctra_dsn` served end to end against a KiCad holding a board of
/// footprints at 0°, 45° and 90°, one with pads turned inside it (#840).
#[cfg(test)]
mod specctra_rotation_served_tests {

    use crate::specctra::test_pin_rotations as pin_rotations;
    use crate::tools::ServerConfig;
    use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board;
    use copperpour_ipc::builders::{distance, pack_any, vec2};
    use copperpour_ipc::proto::kiapi;
    use serde_json::{Value, json};

    const ROTATED: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.kicad_pcb"
    );
    const ROTATED_NATIVE: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.native-kicad-10.dsn"
    );

    /// KiCad's default netclass: 0.2 mm track and clearance, 0.6/0.3 mm via.
    fn default_class() -> kiapi::common::project::NetClass {
        kiapi::common::project::NetClass {
            name: "Default".to_string(),
            board: Some(kiapi::common::project::NetClassBoardSettings {
                clearance: Some(distance(0.2)),
                track_width: Some(distance(0.2)),
                via_stack: Some(kiapi::board::types::PadStack {
                    drill: Some(kiapi::board::types::DrillProperties {
                        diameter: Some(vec2(0.3, 0.3)),
                        ..Default::default()
                    }),
                    copper_layers: vec![kiapi::board::types::PadStackLayer {
                        size: Some(vec2(0.6, 0.6)),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn served_export_turns_only_pins_turned_inside_their_footprint() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir
            .path()
            .canonicalize()
            .unwrap()
            .join("specctra_rotated_footprints_45.kicad_pcb");
        std::fs::write(&board, ROTATED).unwrap();
        let output = dir.path().join("board.dsn");
        let nets = ["GND", "VCC"];
        let server = spawn_kicad_holding_board(&board, move |command| {
            let name = command.type_url.rsplit('.').next().unwrap();
            Some(match name {
                "SaveDocumentToString" => pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: ROTATED.to_string(),
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ),
                "GetNets" => pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: (1..)
                            .zip(nets)
                            .map(|(code, net)| copperpour_ipc::builders::net(net, code))
                            .collect(),
                    },
                    "kiapi.board.commands.NetsResponse",
                ),
                "GetNetClassForNets" => pack_any(
                    &kiapi::board::commands::NetClassForNetsResponse {
                        classes: nets
                            .iter()
                            .map(|net| (net.to_string(), default_class()))
                            .collect(),
                    },
                    "kiapi.board.commands.NetClassForNetsResponse",
                ),
                _ => return None,
            })
        });
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let result = handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 840, "method": "tools/call",
                "params": {"name": "export_specctra_dsn",
                    "arguments": {"board": board, "output": output}}}))
            .await
            .unwrap()
            .result
            .unwrap();

        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], false, "{text}");
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["method"], "kicad_ipc_snapshot");
        assert_eq!(body["pad_count"], 8);
        let dsn = std::fs::read_to_string(&output).unwrap();
        assert_eq!(pin_rotations(&dsn), pin_rotations(ROTATED_NATIVE), "{dsn}");
        assert!(dsn.contains("(place R3 120000 -40000 front 45)"), "{dsn}");
    }
    /// A connector whose two `MP` pads share their number, served (#338):
    /// the DSN carries both as pins on GND, and the manifest beside it names
    /// each one's physical pad.
    #[tokio::test]
    async fn served_export_writes_repeated_pad_numbers_as_separate_pins() {
        const DUPLICATE_MP: &str =
            include_str!("../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.kicad_pcb");
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let board = root.join("specctra_duplicate_mp.kicad_pcb");
        std::fs::write(&board, DUPLICATE_MP).unwrap();
        let output = root.join("board.dsn");
        let nets = ["GND", "VCC"];
        let server = spawn_kicad_holding_board(&board, move |command| {
            let name = command.type_url.rsplit('.').next().unwrap();
            Some(match name {
                "SaveDocumentToString" => pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: DUPLICATE_MP.to_string(),
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ),
                "GetNets" => pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: (1..)
                            .zip(nets)
                            .map(|(code, net)| copperpour_ipc::builders::net(net, code))
                            .collect(),
                    },
                    "kiapi.board.commands.NetsResponse",
                ),
                "GetNetClassForNets" => pack_any(
                    &kiapi::board::commands::NetClassForNetsResponse {
                        classes: nets
                            .iter()
                            .map(|net| (net.to_string(), default_class()))
                            .collect(),
                    },
                    "kiapi.board.commands.NetClassForNetsResponse",
                ),
                _ => return None,
            })
        });
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let result = handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 338, "method": "tools/call",
                "params": {"name": "export_specctra_dsn",
                    "arguments": {"board": board, "output": output,
                        "native_bridge_mode": "disable"}}}))
            .await
            .unwrap()
            .result
            .unwrap();

        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], false, "{text}");
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["pad_count"], 8, "{text}");
        let dsn = std::fs::read_to_string(&output).unwrap();
        assert!(dsn.contains("(pins J1-2 J1-MP J1-MP@1 R1-2 R2-1)"), "{dsn}");
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(body["manifest_output_path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            manifest["schema_version"],
            crate::specctra::MANIFEST_SCHEMA_VERSION
        );
        let j1 = manifest["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|component| component["reference"] == "J1")
            .unwrap();
        let mp = j1["pads"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|pin| pin["pad_number"] == "MP")
            .map(|pin| {
                (
                    pin["dsn_pin"].as_str().unwrap(),
                    pin["pad_uuid"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            mp,
            [
                ("J1-MP", "550c489f-8422-4919-91a6-15d69b43a49a"),
                ("J1-MP@1", "ce9e8222-11b6-4e53-9716-46236e235ef7"),
            ]
        );
    }
}

/// `export_specctra_dsn` served against a KiCad holding a board whose pad
/// has a per-layer padstack (#842).
#[cfg(test)]
mod specctra_padstack_served_tests {

    use crate::tools::ServerConfig;
    use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board;
    use copperpour_ipc::builders::{distance, net, pack_any, vec2};
    use copperpour_ipc::proto::kiapi;
    use serde_json::{Value, json};

    const FRONT_INNER_BACK: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_padstack_front_inner_back.kicad_pcb"
    );

    /// KiCad's default netclass: 0.2 mm track and clearance, 0.6/0.3 mm via.
    fn default_class() -> kiapi::common::project::NetClass {
        kiapi::common::project::NetClass {
            name: "Default".to_string(),
            board: Some(kiapi::common::project::NetClassBoardSettings {
                clearance: Some(distance(0.2)),
                track_width: Some(distance(0.2)),
                via_stack: Some(kiapi::board::types::PadStack {
                    drill: Some(kiapi::board::types::DrillProperties {
                        diameter: Some(vec2(0.3, 0.3)),
                        ..Default::default()
                    }),
                    copper_layers: vec![kiapi::board::types::PadStackLayer {
                        size: Some(vec2(0.6, 0.6)),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// KiCad's own DSN writes this pad's front square on B.Cu too, so the
    /// refusal comes before any bridge is asked, whatever the mode.
    #[tokio::test]
    async fn served_export_refuses_a_per_layer_padstack_in_every_mode() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let board = root.join("specctra_padstack_front_inner_back.kicad_pcb");
        std::fs::write(&board, FRONT_INNER_BACK).unwrap();
        let output = root.join("board.dsn");
        let manifest = root.join("board.dsn.copperpour.json");
        let nets = ["GND", "VCC"];
        let server = spawn_kicad_holding_board(&board, move |command| {
            let name = command.type_url.rsplit('.').next().unwrap();
            Some(match name {
                "SaveDocumentToString" => pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: FRONT_INNER_BACK.to_string(),
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ),
                "GetNets" => pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: (1..)
                            .zip(nets)
                            .map(|(code, name)| net(name, code))
                            .collect(),
                    },
                    "kiapi.board.commands.NetsResponse",
                ),
                "GetNetClassForNets" => pack_any(
                    &kiapi::board::commands::NetClassForNetsResponse {
                        classes: nets
                            .iter()
                            .map(|net| (net.to_string(), default_class()))
                            .collect(),
                    },
                    "kiapi.board.commands.NetClassForNetsResponse",
                ),
                _ => return None,
            })
        });
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        for mode in ["disable", "prefer", "require"] {
            let result = handler
                .handle_message(json!({"jsonrpc": "2.0", "id": 842, "method": "tools/call",
                    "params": {"name": "export_specctra_dsn",
                        "arguments": {"board": board, "output": output,
                            "native_bridge_mode": mode}}}))
                .await
                .unwrap()
                .result
                .unwrap();

            let text = result["content"][0]["text"].as_str().unwrap();
            assert_eq!(result["isError"], true, "{mode}: {text}");
            let error: Value = serde_json::from_str(text).unwrap();
            assert_eq!(error["error"]["kind"], "plan_blocked", "{mode}: {text}");
            assert_eq!(error["error"]["operation"], "export_specctra_dsn");
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains("route it in KiCad")
            );
            assert!(
                error["error"]["reasons"][0]
                    .as_str()
                    .unwrap()
                    .contains("pad J1-1 has a 'front_inner_back' padstack"),
                "{mode}: {text}"
            );
            assert!(!output.exists(), "{mode}");
            assert!(!manifest.exists(), "{mode}");
            assert!(reporter.captured().is_empty(), "{mode}: {text}");
        }
    }

    use super::{handle_check_3d_models, model_is_present};
    use crate::tools::ToolContext;
    use std::path::Path;

    const REAL_MODEL_BOARD: &str =
        include_str!("../../../copperpour-core/tests/fixtures/models-3d/royalblue.kicad_pcb");

    #[test]
    fn check_3d_models_resolves_real_embedded_models_in_either_owner() {
        use copperpour_sexp::{SexpNode, parse_sexp};
        fn without_embedded(mut node: SexpNode) -> SexpNode {
            if let SexpNode::List(children) = &mut node {
                children.retain(|n| n.head() != Some("embedded_files"));
            }
            node
        }
        let root = parse_sexp(REAL_MODEL_BOARD).unwrap();
        let board_without = without_embedded(root.clone());
        let mut embedded = 0;
        for fp in root.find_all("footprint") {
            for model in fp.find_all("model") {
                let path = model.get(1).unwrap().as_str().unwrap();
                if !path.starts_with("kicad-embed://") {
                    continue;
                }
                embedded += 1;
                let fp_without = without_embedded(fp.clone());
                assert!(
                    model_is_present(path, fp, &board_without, None),
                    "footprint: {path}"
                );
                assert!(
                    model_is_present(path, &fp_without, &root, None),
                    "board: {path}"
                );
                assert!(
                    !model_is_present(path, &fp_without, &board_without, None),
                    "missing: {path}"
                );
                assert!(!model_is_present(
                    "kicad-embed://absent.step",
                    fp,
                    &root,
                    None
                ));
            }
        }
        assert_eq!(embedded, 6);
    }

    #[tokio::test]
    async fn check_3d_models_audits_kicad_demo_without_flagging_embedded_models() {
        use crate::mcp::protocol::ToolContent;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/models-3d/royalblue.kicad_pcb"),
            &board,
        )
        .unwrap();
        let before = std::fs::read(&board).unwrap();
        let ctx = ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        for include_dnp in [false, true] {
            let res =
                handle_check_3d_models(&json!({"board": board, "include_dnp": include_dnp}), &ctx)
                    .await
                    .unwrap();
            assert!(!res.is_error, "{res:?}");
            let ToolContent::Text { text } = &res.content[0] else {
                panic!("expected text");
            };
            let parsed: Value = serde_json::from_str(text).unwrap();
            assert_eq!(parsed["verdict"], "ISSUES_FOUND");
            // Five footprints have only embedded models. D3 also has an
            // external WRL, so its overall status depends on installed libraries.
            assert!(parsed["ok_count"].as_u64().unwrap() >= 5, "{parsed}");
            let broken = parsed["broken_models"].as_array().unwrap();
            assert!(!broken.is_empty());
            let missing = parsed["missing_models"].as_array().unwrap();
            for reference in ["J4", "U1", "Y2", "J6", "J5"] {
                assert!(
                    !broken.iter().any(|m| m["reference"] == reference),
                    "{reference}: {parsed}"
                );
                assert!(
                    !missing.iter().any(|m| m["reference"] == reference),
                    "{reference}: {parsed}"
                );
            }
            // Whether D3's external file exists is deliberately not assumed.
            // If D3 is broken, only that WRL may be blamed, never its embed.
            let d3_broken: Vec<_> = broken.iter().filter(|m| m["reference"] == "D3").collect();
            assert!(d3_broken.len() <= 1, "{parsed}");
            for model in d3_broken {
                assert_eq!(
                    model["model_path"],
                    "${KICAD8_3DMODEL_DIR}/LED_SMD.3dshapes/LED_Wurth_150044M155260.wrl"
                );
            }
            assert!(broken.iter().all(|m| {
                !m["model_path"]
                    .as_str()
                    .unwrap()
                    .starts_with("kicad-embed://")
            }));
            if include_dnp {
                assert_eq!(parsed["skipped_dnp"], 0);
            } else {
                assert!(parsed["skipped_dnp"].as_u64().unwrap() > 0);
            }
        }
        assert_eq!(std::fs::read(&board).unwrap(), before);
        let bad_flag = handle_check_3d_models(&json!({"board": board, "include_dnp": "yes"}), &ctx)
            .await
            .unwrap();
        assert!(bad_flag.is_error);
        let wrong = dir.path().join("not_a_board.txt");
        std::fs::write(&wrong, "(not_a_board)").unwrap();
        assert!(
            handle_check_3d_models(&json!({"board": wrong}), &ctx)
                .await
                .unwrap()
                .is_error
        );
    }
}

#[cfg(all(test, unix, feature = "native-bridge"))]
#[path = "native_specctra_order_tests.rs"]
mod native_specctra_order_tests;

/// `export_netlist` ran `sch export netlist` on the board whatever the format.
/// That command does not load a `.kicad_pcb` ("Failed to load schematic") and
/// has no IPC-D-356 format ("Invalid format"), so neither format worked (#155).
#[cfg(test)]
mod netlist_export_tests {
    use super::*;

    use crate::tools::ServerConfig;
    use serde_json::{Value, json};

    struct Run {
        dir: tempfile::TempDir,
        result: Value,
        /// The fake `kicad-cli` command line, or `None` when it never ran.
        argv: Option<String>,
    }

    impl Run {
        fn path(&self, name: &str) -> String {
            self.dir.path().join(name).display().to_string()
        }

        fn body(&self) -> Value {
            serde_json::from_str(self.result["content"][0]["text"].as_str().unwrap()).unwrap()
        }
    }

    /// Calls `export_netlist` on `input` through the served dispatch, in a
    /// directory holding `files`, with a fake `kicad-cli` that records its
    /// command line and writes a KiCad SPICE netlist, whatever the format, to
    /// the file named by `--output`.
    async fn export(files: &[&str], input: &str, format: Option<&str>) -> Run {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        let recorded = dir.path().join("argv.txt");
        let netlist = dir.path().join("kicad.spice");
        std::fs::copy(
            copperpour_tool_api::test_support::core_fixture(
                "spice_netlist_kicad10/worked_example.spice",
            ),
            &netlist,
        )
        .unwrap();
        let netlist = netlist.display();
        let cli = cli::test_support::write_script(
            dir.path(),
            "fake-kicad-cli",
            &format!(
                "#!/bin/sh\nprintf '%s ' \"$@\" > '{}'\n\
                 while [ $# -gt 0 ]; do [ \"$1\" = --output ] && cat '{netlist}' > \"$2\"; shift; done\n",
                recorded.display()
            ),
            &format!(
                "@echo off\r\necho %* > \"{}\"\r\n\
                 :next\r\nif \"%~1\"==\"--output\" (type \"{netlist}\" > \"%~2\")\r\n\
                 shift\r\nif not \"%~1\"==\"\" goto next\r\nexit /b 0\r\n",
                recorded.display()
            ),
        );
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: cli.display().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let mut args = json!({
            "board": dir.path().join(input).display().to_string(),
            "output": dir.path().join("out.net").display().to_string(),
        });
        if let Some(format) = format {
            args["format"] = json!(format);
        }
        let result = handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 199, "method": "tools/call",
                "params": {"name": "export_netlist", "arguments": args}}))
            .await
            .unwrap()
            .result
            .unwrap();
        // Windows quotes batch-file arguments that hold a space.
        let argv = std::fs::read_to_string(&recorded)
            .ok()
            .map(|argv| argv.replace('"', "").trim().to_string());
        Run { dir, result, argv }
    }

    #[tokio::test]
    async fn ipc_runs_pcb_export_ipcd356_on_the_board() {
        for format in ["ipc", "IPC", "ipcd356", "IPC-D-356"] {
            // A schematic beside the board must not divert a board export.
            let run = export(
                &["demo.kicad_pcb", "demo.kicad_sch"],
                "demo.kicad_pcb",
                Some(format),
            )
            .await;
            assert_ne!(run.result["isError"], true, "{format}: {}", run.result);
            let expected = format!(
                "pcb export ipcd356 --output {} {}",
                run.path("out.net"),
                run.path("demo.kicad_pcb")
            );
            assert_eq!(run.argv.as_deref(), Some(expected.as_str()), "{format}");
            let body = run.body();
            assert_eq!(body["format"], format);
            assert!(body.get("source_schematic").is_none(), "{body}");
        }
    }

    #[tokio::test]
    async fn kicad_exports_from_the_schematic_beside_the_board() {
        for format in [None, Some("kicad")] {
            let run = export(
                &["demo.kicad_pcb", "demo.kicad_sch"],
                "demo.kicad_pcb",
                format,
            )
            .await;
            assert_ne!(run.result["isError"], true, "{format:?}: {}", run.result);
            let expected = format!(
                "sch export netlist --output {} --format kicadsexpr {}",
                run.path("out.net"),
                run.path("demo.kicad_sch")
            );
            assert_eq!(run.argv.as_deref(), Some(expected.as_str()), "{format:?}");
            assert_eq!(
                run.body()["source_schematic"],
                run.path("demo.kicad_sch"),
                "{format:?}"
            );
        }
    }

    /// The SPICE netlists are the only ones whose reply lists parts without a model.
    #[tokio::test]
    async fn a_spice_export_lists_the_parts_without_a_model() {
        for (format, references) in [
            ("spice", json!(["SW1", "MK1", "U1"])),
            ("SPICE", json!(["SW1", "MK1", "U1"])),
            ("spicemodel", json!(["SW1", "MK1", "U1"])),
            ("kicad", Value::Null),
        ] {
            let run = export(&["demo.kicad_sch"], "demo.kicad_sch", Some(format)).await;
            assert_ne!(run.result["isError"], true, "{format}: {}", run.result);
            assert_eq!(run.body()["unmodeled_references"], references, "{format}");
        }
    }

    #[tokio::test]
    async fn kicad_without_a_schematic_is_refused_before_kicad_cli_runs() {
        let run = export(&["demo.kicad_pcb"], "demo.kicad_pcb", Some("kicad")).await;

        assert_eq!(run.result["isError"], true, "{}", run.result);
        let body = run.body();
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "board");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("exported from the schematic"), "{message}");
        assert!(message.contains("generate_netlist"), "{message}");
        assert!(message.contains(&run.path("demo.kicad_sch")), "{message}");
        assert_eq!(run.argv, None, "kicad-cli must not run");
        assert!(!run.dir.path().join("out.net").exists());
    }

    #[tokio::test]
    async fn a_schematic_path_still_exports_its_netlist() {
        let run = export(&["demo.kicad_sch"], "demo.kicad_sch", Some("kicad")).await;

        assert_ne!(run.result["isError"], true, "{}", run.result);
        let argv = run.argv.as_deref().unwrap();
        assert!(argv.starts_with("sch export netlist "), "{argv}");
        assert!(argv.ends_with(&run.path("demo.kicad_sch")), "{argv}");
    }

    #[tokio::test]
    async fn ipc_from_a_schematic_path_is_refused() {
        let run = export(&["demo.kicad_sch"], "demo.kicad_sch", Some("ipc")).await;

        assert_eq!(run.result["isError"], true, "{}", run.result);
        assert_eq!(run.body()["error"]["field"], "board");
        assert_eq!(run.argv, None, "kicad-cli must not run");
        assert!(!run.dir.path().join("out.net").exists());
    }

    /// An unknown name reached kicad-cli, which refused it only after it ran
    /// ("Invalid format"). It is refused on `format`, for a board or a
    /// schematic, before kicad-cli runs.
    #[tokio::test]
    async fn an_unknown_format_is_refused_before_kicad_cli_runs() {
        for input in ["demo.kicad_pcb", "demo.kicad_sch"] {
            let run = export(&["demo.kicad_pcb", "demo.kicad_sch"], input, Some("gerber")).await;

            assert_eq!(run.result["isError"], true, "{input}: {}", run.result);
            let body = run.body();
            assert_eq!(body["error"]["kind"], "invalid_argument", "{input}");
            assert_eq!(body["error"]["field"], "format", "{input}");
            let message = body["message"].as_str().unwrap();
            assert!(message.contains("'gerber'"), "{message}");
            assert!(
                message.contains("'ipc'") && message.contains("kicadxml"),
                "{message}"
            );
            assert_eq!(run.argv, None, "{input}: kicad-cli must not run");
            assert!(!run.dir.path().join("out.net").exists(), "{input}");
        }
    }

    /// Every format kicad-cli 10 lists for `sch export netlist` is accepted
    /// under the name the refusal gives for it.
    #[test]
    fn every_listed_schematic_format_is_accepted() {
        for format in SCHEMATIC_NETLIST_FORMATS {
            assert!(cli::netlist_cli_format(format).is_some(), "{format}");
        }
        assert_eq!(cli::netlist_cli_format("SpiceModel"), Some("spicemodel"));
        assert_eq!(cli::netlist_cli_format("ipc"), None);
    }

    #[test]
    fn the_source_follows_the_format_and_the_files_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("demo.kicad_pcb");
        let schematic = dir.path().join("demo.kicad_sch");

        assert_eq!(
            netlist_source(&board, "ipc").ok(),
            Some(NetlistSource::Board(board.clone()))
        );
        assert!(netlist_source(&board, "kicad").is_err());
        // Every schematic netlist format needs the schematic, not only 'kicad'.
        assert!(netlist_source(&board, "spice").is_err());

        std::fs::write(&schematic, "").unwrap();
        assert_eq!(
            netlist_source(&board, "kicad").ok(),
            Some(NetlistSource::Schematic(schematic.clone()))
        );
        assert_eq!(
            netlist_source(&schematic, "kicad").ok(),
            Some(NetlistSource::Schematic(schematic))
        );
    }
}
