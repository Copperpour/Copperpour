//! `sch_export` toolset — export, netlist, ERC, connectivity fix.
//!
//! All export operations delegate to `kicad-cli` via the `cli` module.
//! `export_netlist_summary` and `fix_connectivity` operate directly on
//! S-expression file content so they work without a running KiCAD instance.

use crate::hex::sha256_hex;
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::cli_refusal::{CliInput, output_io_reason, output_name_refusal, output_refusal};
use crate::tools::subsheet::{RootPlot, SubsheetError, subsheet_refusal};
use crate::tools::{
    ToolContext, ToolDef, get_path, invalid_arg, placed_pins, placed_pins_by_reference,
};
use copperpour_sexp::{
    SexpError,
    geometry::{point_on_segment, points_coincident, round6},
    parser::{SexpNode, parse_sexp},
    schematic::{
        extract_labels, extract_symbol_instances, extract_wires, pin_endpoint, read_schematic,
    },
    writer::{
        SexpEdit, apply_edits, direct_children_with_tag, find_direct_child_blocks,
        write_atomic_if_unchanged,
    },
};
use serde_json::json;
use std::path::{Path, PathBuf};

use super::cli;
use super::sch_connectivity::{net_graph_for, saved_net_labels};
use super::sch_row_filter::{include_power_schema, listed_rows, references_schema};

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "export_schematic_svg",
            "Export a schematic to an SVG file using kicad-cli. `output` names the root \
             file; a hierarchy writes one file per sheet, children beside it as \
             <output stem>-<sheetname>.svg, and every file written is reported. The result \
             doubles as a machine-readable geometry source: kicad-cli writes every string \
             twice — visibly as stroke paths, and again as an invisible <text opacity=\"0\"> \
             element carrying x, y, textLength, font-size and text-anchor — so text content, \
             position and width are checkable without rendering a pixel. A child sheet that \
             kicad-cli refuses (KiCad 11) is plotted with the sheets below it from the project's \
             root, at its first placement, reported as `plotted_from_root`.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "output":    { "type": "string", "description": "Output SVG file path; child sheets are written beside it as <stem>-<sheetname>.svg" },
                    "black_and_white": { "type": "boolean", "description": "Render in black and white", "default": false },
                    "theme": { "type": "string", "description": "KiCad colour theme name (optional)" }
                },
                "required": ["schematic", "output"]
            }),
            |args, ctx| async move { handle_export_svg(args, ctx).await }
        ),
        tool!(
            "render_schematic_png",
            "Render a schematic sheet to PNG: kicad-cli SVG export rasterized in-process \
             (deterministic stroke-font rendering, no system fonts consulted). Returns the \
             PNG path and its actual pixel dimensions; with 'inline' true the response also \
             carries the image as an image content block so the caller can look at its own \
             output. Width is \
             capped at 4096 px. 'region' draws one rectangle of the sheet at that width, so \
             its small text can be read: it grows to hold whole any text at least half inside \
             it, cuts other text at its edge, and is returned as drawn. A child sheet that \
             kicad-cli refuses (KiCad 11) is rendered from the project's root, at its first \
             placement, reported as `plotted_from_root`.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "output":    { "type": "string", "description": "Output PNG path (default: alongside the schematic)" },
                    "width_px":  { "type": "integer", "description": "Output width in pixels", "default": 1600, "maximum": MAX_VISUAL_WIDTH },
                    "inline":    { "type": "boolean", "description": "Also return the PNG as an image content block", "default": false },
                    "monochrome": { "type": "boolean", "description": "Render in black and white", "default": false },
                    "region": {
                        "type": "object",
                        "description": "The rectangle to draw, in sheet mm, at least 1 mm each way (default: the whole sheet)",
                        "properties": {
                            "x_min": { "type": "number" },
                            "y_min": { "type": "number" },
                            "x_max": { "type": "number" },
                            "y_max": { "type": "number" }
                        },
                        "required": ["x_min", "y_min", "x_max", "y_max"]
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_render_png(args, ctx).await }
        ),
        tool!(
            "set_visual_baseline",
            "Capture the current render of a schematic sheet as its visual baseline, \
             stored under the project's .copperpour/baselines/ keyed by sheet name, with \
             the source file's hash and the renderer identity recorded so a later \
             compare can tell design drift from a stale renderer.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "width_px":  { "type": "integer", "description": "Baseline render width in pixels", "default": 1600, "maximum": MAX_VISUAL_WIDTH }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_baseline_set(args, ctx).await }
        ),
        tool!(
            "compare_visual_baseline",
            "Re-render a sheet at its stored baseline's width and report pixel drift: \
             changed-pixel percentage against a 2% threshold, the changed region's pixel \
             bounding box, and whether the source file changed since the baseline. \
             'No baseline stored' is an explicit result, not an error; a baseline made \
             by a different renderer version is flagged, never silently trusted.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "inline_diff": { "type": "boolean", "description": "Also return the current render as an image content block for inspection", "default": false }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_baseline_compare(args, ctx).await }
        ),
        tool!(
            "export_schematic_pdf",
            "Export a schematic sheet to a PDF file using kicad-cli. A child sheet that kicad-cli \
             refuses (KiCad 11) is plotted from the project's root, at its first placement, \
             reported as `plotted_from_root`.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "output":    { "type": "string", "description": "Output PDF file path" },
                    "black_and_white": { "type": "boolean", "description": "Render in black and white", "default": false },
                    "all_sheets": { "type": "boolean", "description": "Include all hierarchical sheets; false exports page 1 only", "default": true }
                },
                "required": ["schematic", "output"]
            }),
            |args, ctx| async move { handle_export_pdf(args, ctx).await }
        ),
        tool!(
            "generate_netlist",
            "Generate a KiCAD netlist file from the schematic using kicad-cli. For formats 'spice' \
             and 'spicemodel', `unmodeled_references` lists the parts KiCad wrote without a \
             simulation model: give each a model or exclude it from simulation. Copperpour does \
             not run a simulator. A child sheet that kicad-cli refuses (KiCad 11) is refused \
             naming the project's root.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "output":    { "type": "string", "description": "Output .net file path" },
                    "format": {
                        "type": "string",
                        "description": "Netlist format: 'kicad', 'orcadpcb2', 'cadstar', 'spice'",
                        "default": "kicad"
                    }
                },
                "required": ["schematic", "output"]
            }),
            |args, ctx| async move { handle_generate_netlist(args, ctx).await }
        ),
        tool!(
            "export_netlist_summary",
            "Return a human-readable JSON summary of the schematic netlist: all \
             components, their nets, pin counts. Nets come from labels and from \
             power symbols. Does not require kicad-cli. 'include_power' and 'references' \
             narrow 'components', together when both are given; a reference not on the \
             sheet is refused. component_count is the number of components listed; \
             'nets' and net_count stay the whole sheet's.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "include_power": include_power_schema(),
                    "references": references_schema()
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_export_netlist_summary(args, ctx).await }
        ),
        tool!(
            "run_erc",
            "Run the Electrical Rules Check (ERC) on the schematic via kicad-cli \
             and return a list of violations filtered by severity. Violation \
             positions are millimetres on the sheet; the response's `coordinates` \
             object says whether they were corrected for the KiCad versions that \
             report them 100x too small, passed through, or withheld because the \
             KiCad version could not be classified. A report that is not in \
             kicad-cli's ERC shape is an error, never zero violations. If KiCad \
             rejects the input (exit 3), `malformed_file` includes its diagnostic. \
             With live_schematic, KiCad 11 checks the schematic it has open instead.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "live_schematic": { "type": "boolean", "default": false, "description": "Run KiCad 11's own ERC on the schematic open in KiCad, all sheets, unsaved changes included, without saving. Replaces the editor's ERC markers with those of this run. Right after a save, a kicad-cli ERC can report a few more library mismatches (lib_symbol_mismatch) until the schematic is reopened." },
                    "output":    { "type": "string", "description": "Optional file path to write this tool's response as JSON, violations and coordinate provenance together (not KiCad's own ERC report). The parent directory must already exist." },
                    "severity":  {
                        "type": "string",
                        "description": "Minimum severity to report: 'error', 'warning', 'info'",
                        "enum": ["error", "warning", "info"],
                        "default": "warning"
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_run_erc(args, ctx).await }
        ),
        super::erc_severity::tool(),
        tool!(
            "fix_connectivity",
            "Scan the schematic for near-miss wire endpoints (within snap_tolerance of a \
             pin or label but not exactly on it) and snap them into place. Use dry_run \
             to preview fixes without writing.",
            json!({
                "type": "object",
                "properties": {
                    "schematic":       { "type": "string", "description": "Path to .kicad_sch file" },
                    "snap_tolerance":  { "type": "number", "description": "Snap distance in mm", "default": 0.05 },
                    "dry_run":         { "type": "boolean", "description": "Report fixes without applying them", "default": false }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_fix_connectivity(args, ctx).await }
        ),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_export_svg(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let output_path = get_path(args, "output")?;
    let options = cli::SchematicSvgOptions {
        black_and_white: args["black_and_white"].as_bool().unwrap_or(false),
        theme: args["theme"].as_str(),
    };

    let kicad_cli = &ctx.config.kicad_cli;
    let export = match cli::export_schematic_svg(kicad_cli, &sch_path, &output_path, &options).await
    {
        Ok(export) => export,
        Err(error) => return subsheet_refusal(error, "schematic"),
    };
    let files = export.files;

    let mut response = json!({
        "exported": files[0].display().to_string(),
        "files": files.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "black_and_white": options.black_and_white,
        "theme": options.theme
    });
    report_root_plot(&mut response, export.from_root.as_ref());
    Ok(CallToolResult::json(&response))
}

/// Say which placement was plotted when it came from the project's root.
fn report_root_plot(response: &mut serde_json::Value, from_root: Option<&RootPlot>) {
    if let Some(plot) = from_root {
        response["plotted_from_root"] = json!(plot);
    }
}

const MAX_VISUAL_WIDTH: u64 = 4096;

async fn handle_render_png(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let width_px = match args.get("width_px") {
        None => 1600,
        Some(v) => match v.as_u64() {
            Some(w) if (1..=MAX_VISUAL_WIDTH).contains(&w) => w as u32,
            _ => {
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "width_px".into(),
                        reason: "must be an integer in 1..=4096".into(),
                    },
                    "Argument 'width_px' must be an integer between 1 and 4096",
                ));
            }
        },
    };
    let inline = args["inline"].as_bool().unwrap_or(false);
    let monochrome = args["monochrome"].as_bool().unwrap_or(false);
    let region = match opt_region(args) {
        Ok(region) => region,
        Err(refusal) => return Ok(refusal),
    };

    let output_path = match args.get("output").and_then(|v| v.as_str()) {
        Some(p) => std::path::PathBuf::from(p),
        None => sch_path.with_extension("png"),
    };
    if let Some(refusal) = schematic_source_refusal(&sch_path, "render_schematic_png")? {
        return Ok(refusal);
    }
    if let Some(refusal) = png_output_refusal(&output_path) {
        return Ok(refusal);
    }

    let options = cli::SchematicSvgOptions {
        black_and_white: monochrome,
        theme: None,
    };
    let (rendered, from_root) = match render_sheet_png(
        ctx,
        &sch_path,
        width_px,
        region,
        &options,
        "render_schematic_png",
    )
    .await?
    {
        Ok(rendered) => rendered,
        Err(refusal) => return Ok(refusal),
    };

    if let Err(error) = write_png(&output_path, &rendered.png) {
        return png_write_refusal(&output_path, error);
    }

    // Dimensions come from the produced image, never echoed from the request.
    let mut response = json!({
        "rendered": output_path.display().to_string(),
        "width_px": rendered.width_px,
        "height_px": rendered.height_px,
        "png_bytes": rendered.png.len(),
        "monochrome": monochrome
    });
    if let Some(region) = rendered.region {
        // KiCad writes the sheet's millimetres to four decimals.
        let mm = |value: f64| (value * 1e4).round() / 1e4;
        response["region"] = json!({
            "x_min": mm(region.x_min), "y_min": mm(region.y_min),
            "x_max": mm(region.x_max), "y_max": mm(region.y_max)
        });
    }
    report_root_plot(&mut response, from_root.as_ref());
    Ok(json_with_png(
        &response,
        inline.then_some(&rendered.png[..]),
    ))
}

/// The `region` argument, or `None` for the whole sheet.
fn opt_region(
    args: &serde_json::Value,
) -> Result<Option<copperpour_render::Region>, CallToolResult> {
    let region = &args["region"];
    if region.is_null() {
        return Ok(None);
    }
    let mm = |key: &str| {
        region[key]
            .as_f64()
            .ok_or_else(|| invalid_arg(&format!("region.{key}"), "must be a number of mm"))
    };
    let region = copperpour_render::Region {
        x_min: mm("x_min")?,
        y_min: mm("y_min")?,
        x_max: mm("x_max")?,
        y_max: mm("y_max")?,
    };
    // A region near zero size would come out as a blank image.
    if region.x_max - region.x_min < 1.0 || region.y_max - region.y_min < 1.0 {
        return Err(invalid_arg(
            "region",
            "x_max must be at least 1 mm more than x_min, and y_max than y_min",
        ));
    }
    Ok(Some(region))
}

/// Check the requested PNG path before starting kicad-cli.
fn png_output_refusal(output: &Path) -> Option<CallToolResult> {
    if output.file_name().is_none()
        || output.as_os_str().as_encoded_bytes().contains(&0)
        || output.to_string_lossy().ends_with(std::path::is_separator)
        || output.is_dir()
    {
        return Some(invalid_arg(
            "output",
            "must name a PNG file, not a directory, and must not contain NUL",
        ));
    }
    None
}

fn write_png(output: &Path, png: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output, png)
}

/// The typed refusal for a PNG the caller's `output` could not take; any
/// other write failure stays reportable.
fn png_write_refusal(output: &Path, error: std::io::Error) -> anyhow::Result<CallToolResult> {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::PermissionDenied
        | ErrorKind::NotADirectory
        | ErrorKind::IsADirectory
        | ErrorKind::AlreadyExists
        | ErrorKind::ReadOnlyFilesystem
        | ErrorKind::NotFound
        | ErrorKind::InvalidFilename => Ok(invalid_arg(
            "output",
            format!(
                "cannot write '{}': {error}. Choose an output path in a writable directory.",
                output.display()
            ),
        )),
        _ => Err(error.into()),
    }
}

/// The JSON report, followed by `png` as an MCP image block when given. An
/// image block reaches a model as a picture; the same bytes as a base64
/// string inside the JSON reached it as ~200k characters of text it could not
/// look at.
fn json_with_png(response: &serde_json::Value, png: Option<&[u8]>) -> CallToolResult {
    let mut result = CallToolResult::json(response);
    if let Some(png) = png {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        result
            .content
            .extend(CallToolResult::image(data, "image/png").content);
    }
    result
}

/// Baseline storage for a sheet: `<project>/.copperpour/baselines/<stem>.png`
/// plus a sibling json carrying the facts a compare needs. The project
/// directory is the schematic's parent — baselines belong to the design they
/// describe.
fn baseline_paths(
    sch_path: &std::path::Path,
) -> anyhow::Result<(std::path::PathBuf, std::path::PathBuf)> {
    let parent = sch_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("schematic path has no parent directory"))?;
    let stem = sch_path
        .file_stem()
        .ok_or_else(|| anyhow::anyhow!("schematic path has no file name"))?
        .to_string_lossy()
        .into_owned();
    let dir = crate::app_dirs::project_state_dir(parent).join("baselines");
    Ok((
        dir.join(format!("{stem}.png")),
        dir.join(format!("{stem}.json")),
    ))
}

async fn render_sheet_png(
    ctx: &ToolContext,
    sch_path: &std::path::Path,
    width_px: u32,
    region: Option<copperpour_render::Region>,
    options: &cli::SchematicSvgOptions<'_>,
    operation: &str,
) -> anyhow::Result<Result<(copperpour_render::Rendered, Option<RootPlot>), CallToolResult>> {
    // Keep the intermediate SVG away from caller files.
    let svg_dir = tempfile::tempdir()?;
    let kicad_cli = &ctx.config.kicad_cli;
    let (svg_path, from_root) =
        match cli::render_schematic_svg(kicad_cli, sch_path, svg_dir.path(), options).await {
            Ok(rendered) => rendered,
            Err(error) => {
                return schematic_cli_refusal(error.as_ref(), sch_path, kicad_cli, operation)
                    .map(Err)
                    .ok_or(error);
            }
        };
    let svg_bytes = std::fs::read(&svg_path)?;
    let rendered = match region {
        None => copperpour_render::svg_to_png(&svg_bytes, width_px),
        Some(region) => copperpour_render::svg_region_to_png(&svg_bytes, width_px, region),
    };
    Ok(rendered
        .map(|rendered| (rendered, from_root))
        .map_err(|error| {
            if let Some(refusal) = error.downcast_ref::<copperpour_render::RegionRefusal>() {
                return invalid_arg("region", refusal.to_string());
            }
            visual_plan_blocked(
                operation,
                format!(
                    "kicad-cli exported '{}' but rasterization refused it: {error:#}",
                    copperpour_sexp::paths::display_path(sch_path)
                ),
            )
        }))
}

async fn handle_baseline_set(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let width_px = match args.get("width_px") {
        None => 1600u32,
        Some(v) => match v.as_u64() {
            Some(w) if (1..=MAX_VISUAL_WIDTH).contains(&w) => w as u32,
            _ => {
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "width_px".into(),
                        reason: "must be an integer in 1..=4096".into(),
                    },
                    "Argument 'width_px' must be an integer between 1 and 4096",
                ));
            }
        },
    };

    let source_bytes = std::fs::read(&sch_path)?;
    let (rendered, from_root) = match render_sheet_png(
        ctx,
        &sch_path,
        width_px,
        None,
        &cli::SchematicSvgOptions::default(),
        "set_visual_baseline",
    )
    .await?
    {
        Ok(rendered) => rendered,
        Err(refusal) => return Ok(refusal),
    };

    let (png_path, json_path) = baseline_paths(&sch_path)?;
    std::fs::create_dir_all(png_path.parent().expect("baseline dir has parent"))?;
    std::fs::write(&png_path, &rendered.png)?;

    let source_sha256 = sha256_hex(&source_bytes);
    let meta = json!({
        "sheet": sch_path.display().to_string(),
        "source_sha256": source_sha256,
        "width_px": rendered.width_px,
        "height_px": rendered.height_px,
        "renderer": copperpour_render::RENDERER_ID,
    });
    std::fs::write(
        &json_path,
        format!("{}\n", serde_json::to_string_pretty(&meta)?),
    )?;

    // Report what was stored by re-reading it — the write is not its own witness.
    let stored = std::fs::metadata(&png_path)?.len();
    let mut response = json!({
        "baseline_png": png_path.display().to_string(),
        "baseline_meta": json_path.display().to_string(),
        "png_bytes": stored,
        "width_px": rendered.width_px,
        "height_px": rendered.height_px,
        "source_sha256": source_sha256,
        "renderer": copperpour_render::RENDERER_ID,
    });
    report_root_plot(&mut response, from_root.as_ref());
    Ok(CallToolResult::json(&response))
}

/// Drift above this percentage of changed pixels is reported as DRIFT.
const DRIFT_THRESHOLD_PCT: f64 = 2.0;

async fn handle_baseline_compare(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let inline_diff = args["inline_diff"].as_bool().unwrap_or(false);

    let (png_path, json_path) = baseline_paths(&sch_path)?;
    if !png_path.exists() || !json_path.exists() {
        // An explicit result, not an error: "you have no baseline yet" is a
        // normal state the caller acts on by setting one.
        return Ok(CallToolResult::json(&json!({
            "status": "no_baseline",
            "detail": "No stored baseline for this sheet; call set_visual_baseline first.",
        })));
    }

    let meta: serde_json::Value = match serde_json::from_slice(&std::fs::read(&json_path)?) {
        Ok(meta) => meta,
        Err(error) => return Ok(malformed_baseline_metadata(&json_path, error.to_string())),
    };
    let baseline_width = meta["width_px"]
        .as_u64()
        .filter(|w| (1..=MAX_VISUAL_WIDTH).contains(w));
    let Some(baseline_width) = baseline_width else {
        return Ok(malformed_baseline_metadata(
            &json_path,
            format!("expected width_px as an integer in 1..={MAX_VISUAL_WIDTH}"),
        ));
    };

    let mut warnings = Vec::new();
    if meta["renderer"] != json!(copperpour_render::RENDERER_ID) {
        warnings.push(format!(
            "baseline_stale_renderer: baseline was rendered by {} but this binary renders \
             with {} — pixel drift may be renderer drift; re-set the baseline to clear",
            meta["renderer"],
            copperpour_render::RENDERER_ID
        ));
    }

    let source_bytes = std::fs::read(&sch_path)?;
    let current_sha = sha256_hex(&source_bytes);
    let source_changed = meta["source_sha256"] != json!(current_sha);

    // Compare at the BASELINE's width so pixel counts stay commensurable.
    let (rendered, from_root) = match render_sheet_png(
        ctx,
        &sch_path,
        baseline_width as u32,
        None,
        &cli::SchematicSvgOptions::default(),
        "compare_visual_baseline",
    )
    .await?
    {
        Ok(rendered) => rendered,
        Err(refusal) => return Ok(refusal),
    };
    let baseline_png = std::fs::read(&png_path)?;
    let diff = match copperpour_render::diff_pngs(&baseline_png, &rendered.png) {
        Ok(diff) => diff,
        Err(error) if error.downcast_ref() == Some(&copperpour_render::PngDecodeSource::Before) => {
            let path = copperpour_sexp::paths::display_path(&png_path);
            let reason = format!("{error:#}");
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: path.clone(),
                    reason: reason.clone(),
                },
                format!("Cannot decode stored baseline '{path}': {reason}. Re-set the baseline."),
            ));
        }
        Err(error) => {
            return Ok(visual_plan_blocked(
                "compare_visual_baseline",
                format!(
                    "Cannot compare the current render of '{}': {error:#}",
                    copperpour_sexp::paths::display_path(&sch_path)
                ),
            ));
        }
    };

    // The threshold judges change against the DRAWING, not the mostly-blank
    // page: a page-relative percentage under-reports by an order of
    // magnitude on a normal sheet.
    let status = if diff.changed_pct_of_content > DRIFT_THRESHOLD_PCT {
        "DRIFT"
    } else {
        "PASS"
    };
    let mut response = json!({
        "status": status,
        "changed_pct_of_content": diff.changed_pct_of_content,
        "content_pixels": diff.content_pixels,
        "changed_pct_of_page": diff.changed_pct,
        "changed_pixels": diff.changed_pixels,
        "total_pixels": diff.total_pixels,
        "threshold_pct": DRIFT_THRESHOLD_PCT,
        "changed_bbox_px": diff.changed_bbox.map(|(x0, y0, x1, y1)| json!({
            "x_min": x0, "y_min": y0, "x_max": x1, "y_max": y1
        })),
        "source_changed_since_baseline": source_changed,
        "baseline_renderer": meta["renderer"],
        "warnings": warnings,
    });
    report_root_plot(&mut response, from_root.as_ref());
    Ok(json_with_png(
        &response,
        inline_diff.then_some(&rendered.png[..]),
    ))
}

fn malformed_baseline_metadata(path: &std::path::Path, reason: String) -> CallToolResult {
    let path = copperpour_sexp::paths::display_path(path);
    let message =
        format!("Cannot use baseline metadata at '{path}': {reason}. Re-set the baseline.");
    CallToolResult::error_kind(ToolErrorKind::MalformedFile { path, reason }, message)
}

fn visual_plan_blocked(operation: &str, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons: vec![message.clone()],
        },
        message,
    )
}

async fn handle_export_pdf(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let output_path = get_path(args, "output")?;
    if let Some(refusal) = output_name_refusal(&output_path, "PDF") {
        return Ok(refusal);
    }
    if let Some(refusal) = schematic_source_refusal(&sch_path, "export_schematic_pdf")? {
        return Ok(refusal);
    }
    let options = cli::SchematicPdfOptions {
        black_and_white: args["black_and_white"].as_bool().unwrap_or(false),
        all_sheets: args["all_sheets"].as_bool().unwrap_or(true),
    };

    let exported =
        cli::export_schematic_pdf(&ctx.config.kicad_cli, &sch_path, &output_path, &options).await;
    let from_root = match exported {
        Ok(from_root) => from_root,
        Err(error) => {
            return pdf_export_refusal(&error, &sch_path, &ctx.config.kicad_cli).ok_or(error);
        }
    };

    let mut response = json!({
        "exported": output_path.display().to_string(),
        "black_and_white": options.black_and_white,
        "all_sheets": options.all_sheets
    });
    report_root_plot(&mut response, from_root.as_ref());
    Ok(CallToolResult::json(&response))
}

fn schematic_source_refusal(
    path: &Path,
    operation: &str,
) -> std::io::Result<Option<CallToolResult>> {
    schematic_input(path, operation).open_refusal()
}

fn schematic_input<'a>(path: &'a Path, operation: &'a str) -> CliInput<'a> {
    CliInput {
        path,
        field: "schematic",
        operation,
    }
}

/// The typed refusal for a PDF export that failed because of its request or
/// the setup, before anything was written to `output`; `None` for a failure
/// that stays reportable.
fn pdf_export_refusal(
    error: &anyhow::Error,
    schematic: &Path,
    kicad_cli: &str,
) -> Option<CallToolResult> {
    output_refusal(error, "pdf").or_else(|| {
        schematic_cli_refusal(error.as_ref(), schematic, kicad_cli, "export_schematic_pdf")
    })
}

// Match only the top-level CLI failure. ERC can wrap it in a reportable
// cleanup error, and its temporary report is not the caller's `output`.
fn schematic_cli_refusal(
    error: &(dyn std::error::Error + 'static),
    schematic: &Path,
    kicad_cli: &str,
    operation: &str,
) -> Option<CallToolResult> {
    if let Some(error) = error.downcast_ref::<SubsheetError>() {
        return Some(error.to_tool_result("schematic"));
    }
    schematic_input(schematic, operation).cli_refusal(error, kicad_cli)
}

async fn handle_generate_netlist(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let output_path = get_path(args, "output")?;
    let format = args["format"].as_str().unwrap_or("kicad");

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if let Err(error) =
        cli::export_netlist(&ctx.config.kicad_cli, &sch_path, &output_path, format).await
    {
        return subsheet_refusal(error, "schematic");
    }

    let mut response = json!({
        "exported": output_path.display().to_string(),
        "format": format
    });
    cli::attach_unmodeled_references(&mut response, format, &output_path)?;
    Ok(CallToolResult::json(&response))
}

async fn handle_export_netlist_summary(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let (_, tree) = read_schematic(&sch_path)?;

    let instances = extract_symbol_instances(&tree);
    let wires = extract_wires(&tree);
    let labels = saved_net_labels(&tree);
    let placed = placed_pins_by_reference(&tree);

    let mut g = net_graph_for(&tree, &wires, &labels);

    // Collect distinct net names
    let mut net_names: Vec<String> = labels.iter().map(|l| l.net.clone()).collect();
    net_names.sort();
    net_names.dedup();

    // Filtered only here, so the nets above are the whole sheet's.
    let instances = match listed_rows(args, instances, |inst| &inst.reference) {
        Ok(instances) => instances,
        Err(refusal) => return Ok(refusal),
    };

    // Build per-component net map
    let components: Vec<serde_json::Value> = instances
        .iter()
        .map(|inst| {
            let pins: Vec<serde_json::Value> = placed
                .iter()
                .find(
                    |(placed_instance, _)| match (&placed_instance.uuid, &inst.uuid) {
                        (Some(placed_uuid), Some(uuid)) => placed_uuid == uuid,
                        _ => {
                            placed_instance.reference == inst.reference
                                && placed_instance.unit == inst.unit
                                && placed_instance.x == inst.x
                                && placed_instance.y == inst.y
                                && placed_instance.lib_symbol_name() == inst.lib_symbol_name()
                        }
                    },
                )
                .map(|(_, pins)| {
                    pins.iter()
                        .map(|(pin, transform)| {
                            let (px, py) = pin_endpoint(pin, *transform);
                            let (x, y) = g.pin_position(pin, *transform);
                            let net = g.net_at(x, y).unwrap_or_else(|| "~".to_string());
                            json!({
                                "number": pin.number,
                                "name": pin.name,
                                "net": net,
                                "x": px, "y": py
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            json!({
                "reference": inst.reference,
                "value": inst.value,
                "footprint": inst.footprint,
                "lib_id": inst.lib_id,
                "pin_count": pins.len(),
                "pins": pins
            })
        })
        .collect();

    Ok(CallToolResult::json(&json!({
        "component_count": components.len(),
        "net_count": net_names.len(),
        "nets": net_names,
        "components": components
    })))
}

/// ERC positions ride on the entry itself as a pair of keys, not as a nested
/// object. A location is `x`/`y`; the raw KiCad coordinate kept when the
/// writing version could not be classified is deliberately not, because it is
/// not a location and a caller reading only `x`/`y` must not pick it up.
fn flatten_pos(
    entry: &mut serde_json::Value,
    pos: Option<&cli::ReportPos>,
    (x_key, y_key): (&str, &str),
) {
    if let Some(pos) = pos {
        entry[x_key] = json!(pos.x);
        entry[y_key] = json!(pos.y);
    }
}

const LOCATION_KEYS: (&str, &str) = ("x", "y");
const KICAD_REPORTED_KEYS: (&str, &str) = ("kicad_reported_x", "kicad_reported_y");

/// Shape an ERC run into the tool's response: the violations at or above
/// `min_severity`, and what the coordinates on them are worth.
fn erc_response(report: &cli::ErcReport, min_severity: &str) -> serde_json::Value {
    let min_rank = crate::tools::severity_rank(min_severity);

    let filtered: Vec<serde_json::Value> = report
        .violations
        .iter()
        .filter(|v| crate::tools::severity_rank(&v.severity) >= min_rank)
        .map(|v| {
            let items: Vec<serde_json::Value> = v
                .items
                .iter()
                .map(|item| {
                    let mut entry = json!({ "description": item.description });
                    flatten_pos(&mut entry, item.pos.as_ref(), LOCATION_KEYS);
                    flatten_pos(
                        &mut entry,
                        item.kicad_reported_pos.as_ref(),
                        KICAD_REPORTED_KEYS,
                    );
                    if let Some(uuid) = &item.uuid {
                        entry["uuid"] = json!(uuid);
                    }
                    entry
                })
                .collect();
            let mut entry = json!({
                "severity": v.severity,
                "description": v.description,
                // KiCad's stable key for the rule; `description` is prose.
                "rule": v.rule,
                // A pin conflict names two pins, and `description` above
                // carries only the first.
                "items": items,
            });
            if let Some(sheet) = &v.sheet {
                entry["sheet"] = json!(sheet);
            }
            // The violation's own x/y predate `items` and stay the first
            // item's — including when that item's coordinate was withheld.
            if let Some(first) = v.items.first() {
                flatten_pos(&mut entry, first.pos.as_ref(), LOCATION_KEYS);
                flatten_pos(
                    &mut entry,
                    first.kicad_reported_pos.as_ref(),
                    KICAD_REPORTED_KEYS,
                );
            }
            entry
        })
        .collect();

    let error_count = filtered.iter().filter(|v| v["severity"] == "error").count();
    let warning_count = filtered
        .iter()
        .filter(|v| v["severity"] == "warning")
        .count();

    json!({
        "total": filtered.len(),
        "errors": error_count,
        "warnings": warning_count,
        // What the positions above are worth. KiCad's ERC JSON writer reported
        // every coordinate at 1/100 of its true value up to 10.0.6 (#541,
        // kicad#25582), so a caller cannot read x/y without knowing which side
        // of that fix wrote the report.
        "coordinates": report.coordinates,
        "violations": filtered
    })
}

async fn handle_run_erc(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    use serde_json::Value;

    let sch_path = get_path(args, "schematic")?;
    let min_severity = match args.get("severity") {
        None => "warning",
        Some(Value::String(level)) if matches!(level.as_str(), "error" | "warning" | "info") => {
            level
        }
        Some(_) => {
            return Ok(invalid_arg(
                "severity",
                "expected 'error', 'warning' or 'info'",
            ));
        }
    };
    let output = match args.get("output") {
        None => None,
        Some(Value::String(path)) => Some(Path::new(path)),
        Some(_) => return Ok(invalid_arg("output", "expected a string")),
    };
    let live = match args.get("live_schematic") {
        None => false,
        Some(Value::Bool(live)) => *live,
        Some(_) => return Ok(invalid_arg("live_schematic", "expected a boolean")),
    };

    if let Some(refusal) = schematic_source_refusal(&sch_path, "run_erc")? {
        return Ok(refusal);
    }
    if let Some(refusal) = under_another_top_level_sheet(&sch_path) {
        return Ok(refusal);
    }
    let owning_root = match owning_project_root(&sch_path) {
        Ok(root) => root,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Some(root) = owning_root {
        // Structured, not free text: a caller can react to `invalid_argument`
        // on `schematic` by retrying against the named root, which is exactly
        // what the message says to do.
        let reason = format!(
            "{} is a sheet inside the project rooted at {}, not a project root of its own. \
             kicad-cli treats the file it is handed as the root and looks for a .kicad_pro \
             beside it, so the project's sym-lib-table is never read and every symbol from a \
             project library is reported as an unknown library — violations that describe the \
             invocation, not the design. ERC covers the whole hierarchy in any case: run it on \
             {}.",
            sch_path.display(),
            root.display(),
            root.display()
        );
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "schematic".to_string(),
                reason: reason.clone(),
            },
            reason,
        ));
    }

    if let Some(output) = output
        && let Some(refusal) = erc_output_refusal(output).or_else(erc_filename_error)?
    {
        return Ok(refusal);
    }

    let kicad_cli = &ctx.config.kicad_cli;
    let report = if live {
        match super::erc_live::check(ctx, &sch_path).await? {
            Ok(report) => report,
            Err(refusal) => return Ok(refusal),
        }
    } else {
        match cli::run_erc(kicad_cli, &sch_path).await {
            Ok(report) => report,
            Err(error) => {
                return schematic_cli_refusal(error.as_ref(), &sch_path, kicad_cli, "run_erc")
                    .ok_or(error);
            }
        }
    };
    let mut response = erc_response(&report, min_severity);
    if live {
        super::erc_live::provenance(&mut response, &sch_path);
    }

    // Optionally write the report to a file. The whole response goes in, not
    // the violation array alone: the file is the copy that gets handed to
    // another tool or another person, and a coordinate must not travel
    // without the `coordinates` block saying what it is worth.
    if let Some(out_path) = output {
        let payload = serde_json::to_string_pretty(&response)?;
        if let Err(error) = std::fs::write(out_path, payload) {
            return erc_write_refusal(out_path, error);
        }
    }

    Ok(CallToolResult::json(&response))
}

fn erc_write_refusal(output: &Path, error: std::io::Error) -> anyhow::Result<CallToolResult> {
    match output_io_reason(output, &error) {
        Some(reason) => Ok(invalid_arg("output", reason)),
        None => Err(error.into()),
    }
}

fn erc_filename_error(error: std::io::Error) -> std::io::Result<Option<CallToolResult>> {
    if error.kind() == std::io::ErrorKind::InvalidFilename {
        return Ok(Some(invalid_arg(
            "output",
            format!("{error}. Choose a shorter, valid filename and retry."),
        )));
    }
    Err(error)
}

/// Check the requested report path before starting ERC.
fn erc_output_refusal(output: &Path) -> std::io::Result<Option<CallToolResult>> {
    use std::io::ErrorKind;

    if output.file_name().is_none()
        || output.as_os_str().as_encoded_bytes().contains(&0)
        || output.to_string_lossy().ends_with(std::path::is_separator)
    {
        return Ok(Some(invalid_arg(
            "output",
            "must name a report file, not a directory, and must not contain NUL",
        )));
    }
    match std::fs::metadata(output) {
        Ok(metadata) if metadata.is_dir() => {
            return Ok(Some(invalid_arg(
                "output",
                "must name a report file, not a directory",
            )));
        }
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            return Ok(Some(invalid_arg(
                "output",
                format!(
                    "cannot access '{}': {error}. Choose a writable directory.",
                    output.display()
                ),
            )));
        }
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
        Err(error) => return Err(error),
    }
    // A bare filename has an empty parent, meaning the working directory.
    let parent = output.parent().unwrap_or(Path::new("."));
    match std::fs::metadata(Path::new(".").join(parent)) {
        Ok(metadata) if metadata.is_dir() => Ok(None),
        Ok(_) => {
            let reason = format!("ERC output parent is not a directory: {}", parent.display());
            Ok(Some(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "output".to_string(),
                    reason: reason.clone(),
                },
                reason,
            )))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Some(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(parent),
            format!("ERC output directory not found: {}", parent.display()),
        ))),
        Err(error) if error.kind() == ErrorKind::NotADirectory => Ok(Some(invalid_arg(
            "output",
            format!(
                "'{}' is not a directory: {error}. Choose an existing directory.",
                parent.display()
            ),
        ))),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Ok(Some(invalid_arg(
            "output",
            format!(
                "cannot access '{}': {error}. Choose a writable directory.",
                parent.display()
            ),
        ))),
        Err(error) => Err(error),
    }
}

async fn handle_fix_connectivity(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let snap_tol = args["snap_tolerance"].as_f64().unwrap_or(0.05);
    let dry_run = args["dry_run"].as_bool().unwrap_or(false);
    let exact_tol = 0.01_f64;

    let (content, tree) = read_schematic(&sch_path)?;
    let wires = extract_wires(&tree);
    let labels = extract_labels(&tree);

    // Collect all valid snap targets: pin endpoints + label positions + wire endpoints
    let mut snap_targets: Vec<(f64, f64)> = Vec::new();

    for (pin, transform) in placed_pins(&tree) {
        snap_targets.push(pin_endpoint(&pin, transform));
    }
    for l in &labels {
        snap_targets.push((l.x, l.y));
    }
    for w in &wires {
        snap_targets.push((w.x1, w.y1));
        snap_targets.push((w.x2, w.y2));
    }

    let mut fixes = Vec::new();

    for w in &wires {
        for (is_start, (px, py)) in &[(true, (w.x1, w.y1)), (false, (w.x2, w.y2))] {
            let px = *px;
            let py = *py;
            // Count how many targets are exactly at this point
            // (count >= 2 → there is at least one other connected thing)
            let exact_count = snap_targets
                .iter()
                .filter(|(tx, ty)| points_coincident(px, py, *tx, *ty, exact_tol))
                .count();

            if exact_count >= 2 {
                continue; // already connected
            }
            // Also consider T-junctions (endpoint in middle of another wire)
            if wires.iter().any(|w2| {
                point_on_segment(px, py, w2.x1, w2.y1, w2.x2, w2.y2, exact_tol)
                    && !points_coincident(px, py, w2.x1, w2.y1, exact_tol)
                    && !points_coincident(px, py, w2.x2, w2.y2, exact_tol)
            }) {
                continue; // T-junction — already connected
            }

            // A geometric near miss is still ambiguous when two distinct
            // destinations are in range. Refuse instead of depending on file
            // order to choose one.
            let mut raw_near = Vec::new();
            for &(tx, ty) in &snap_targets {
                let dist = ((px - tx).powi(2) + (py - ty).powi(2)).sqrt();
                let own_other_endpoint = if *is_start {
                    (w.x2, w.y2)
                } else {
                    (w.x1, w.y1)
                };
                if dist > exact_tol
                    && dist <= snap_tol
                    && !points_coincident(
                        tx,
                        ty,
                        own_other_endpoint.0,
                        own_other_endpoint.1,
                        exact_tol,
                    )
                {
                    raw_near.push((tx, ty));
                }
            }
            let near = distinct_geometric_destinations(&raw_near, exact_tol);
            if near.len() > 1 {
                let target = format!(
                    "wire {} {} endpoint at ({px}, {py})",
                    w.uuid.as_deref().unwrap_or("without UUID"),
                    if *is_start { "start" } else { "end" }
                );
                let candidates = near
                    .iter()
                    .map(|(x, y)| format!("({x}, {y})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Ok(stale_connectivity_target(
                    target,
                    format!("more than one snap destination was observed: {candidates}"),
                ));
            }

            if let Some(&(tx, ty)) = near.first() {
                let Some(uuid) = &w.uuid else {
                    let target = format!("wire endpoint at ({px}, {py})");
                    return Ok(stale_connectivity_target(
                        target,
                        "the wire has no UUID and cannot be identified after a concurrent edit",
                    ));
                };
                fixes.push(PlannedWireFix {
                    uuid: uuid.clone(),
                    endpoint: if *is_start {
                        WireEndpoint::Start
                    } else {
                        WireEndpoint::End
                    },
                    from: (px, py),
                    // A pin endpoint is an f64 sum: 101.6 - 3.81 is
                    // 97.78999999999999. Plan the point KiCad writes (#766).
                    to: (round6(tx), round6(ty)),
                });
            }
        }
    }

    // When two loose wire ends see only each other, the independently planned
    // fixes point in opposite directions. Applying both would merely swap the
    // coordinates and leave the wires disconnected. Keep the target with the
    // lexicographically smaller stable item key stationary and move only its
    // peer onto it.
    let mut keep = vec![true; fixes.len()];
    for left in 0..fixes.len() {
        for right in (left + 1)..fixes.len() {
            if points_coincident(
                fixes[left].from.0,
                fixes[left].from.1,
                fixes[right].to.0,
                fixes[right].to.1,
                exact_tol,
            ) && points_coincident(
                fixes[left].to.0,
                fixes[left].to.1,
                fixes[right].from.0,
                fixes[right].from.1,
                exact_tol,
            ) {
                if fixes[left].stable_key() <= fixes[right].stable_key() {
                    keep[left] = false;
                } else {
                    keep[right] = false;
                }
            }
        }
    }
    fixes = fixes
        .into_iter()
        .zip(keep)
        .filter_map(|(fix, keep)| keep.then_some(fix))
        .collect();

    // Resolve every target structurally before constructing a replacement. A
    // failure refuses the whole operation and leaves the document unchanged.
    let mut file_edits = Vec::with_capacity(fixes.len());
    for fix in &fixes {
        let (start, end) = match wire_endpoint_block(&content, &fix.uuid, fix.endpoint) {
            Ok(range) => range,
            Err(error) => return Ok(error.into_result()),
        };
        let tag = parse_sexp(&content[start..end])
            .ok()
            .and_then(|node| node.head().map(ToOwned::to_owned))
            .unwrap_or_else(|| "xy".to_owned());
        file_edits.push(SexpEdit::replace(
            start,
            end,
            format!("({tag} {} {})", fix.to.0, fix.to.1),
        ));
    }

    if dry_run || fixes.is_empty() {
        return Ok(CallToolResult::json(&json!({
            "fixes_found": fixes.len(),
            "applied": false,
            "dry_run": dry_run,
            "fixes": fixes.iter().map(PlannedWireFix::as_json).collect::<Vec<_>>()
        })));
    }

    let new_content = apply_edits(content.clone(), file_edits);
    if let Err(error) = write_atomic_if_unchanged(&sch_path, &content, &new_content) {
        if let Some(refusal) = connectivity_write_refusal(&sch_path, &error) {
            return Ok(refusal);
        }
        return Err(error.into());
    }

    // Never report the requested coordinates as though they were committed.
    // Reparse the saved document and derive every returned endpoint from it.
    let (committed, _) = read_schematic(&sch_path)?;
    let mut observed = Vec::with_capacity(fixes.len());
    for fix in &fixes {
        let actual = match observed_wire_endpoint(&committed, &fix.uuid, fix.endpoint) {
            Ok(point) => point,
            Err(error) => return Ok(error.into_result()),
        };
        if !points_coincident(actual.0, actual.1, fix.to.0, fix.to.1, 1e-9) {
            return Ok(stale_connectivity_target(
                format!("wire {} {} endpoint", fix.uuid, fix.endpoint.name()),
                format!(
                    "committed readback was ({}, {}) instead of ({}, {})",
                    actual.0, actual.1, fix.to.0, fix.to.1
                ),
            ));
        }
        observed.push(json!({
            "wire_uuid": fix.uuid,
            "endpoint": fix.endpoint.name(),
            "from": { "x": fix.from.0, "y": fix.from.1 },
            "to": { "x": actual.0, "y": actual.1 }
        }));
    }

    Ok(CallToolResult::json(&json!({
        "fixes_found": observed.len(),
        "applied": !observed.is_empty(),
        "dry_run": false,
        "fixes": observed
    })))
}

/// Collapse different schematic objects that identify the same geometric
/// destination. Ambiguity is about coordinates, not how many pins, labels, or
/// wire endpoints happen to coexist there.
fn distinct_geometric_destinations(candidates: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    let mut destinations = Vec::new();
    for &(x, y) in candidates {
        if !destinations
            .iter()
            .any(|&(dx, dy)| points_coincident(x, y, dx, dy, tolerance))
        {
            destinations.push((x, y));
        }
    }
    destinations
}

#[derive(Clone, Copy, Debug)]
enum WireEndpoint {
    Start,
    End,
}

impl WireEndpoint {
    fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
        }
    }
}

#[derive(Debug)]
struct PlannedWireFix {
    uuid: String,
    endpoint: WireEndpoint,
    from: (f64, f64),
    to: (f64, f64),
}

impl PlannedWireFix {
    fn stable_key(&self) -> (&str, &'static str) {
        (&self.uuid, self.endpoint.name())
    }

    fn as_json(&self) -> serde_json::Value {
        json!({
            "wire_uuid": self.uuid,
            "endpoint": self.endpoint.name(),
            "from": { "x": self.from.0, "y": self.from.1 },
            "to": { "x": self.to.0, "y": self.to.1 }
        })
    }
}

#[derive(Debug)]
enum ConnectivityTargetError {
    Ambiguous {
        target: String,
        candidates: Vec<String>,
    },
    Stale {
        target: String,
        reason: String,
    },
}

impl ConnectivityTargetError {
    fn into_result(self) -> CallToolResult {
        match self {
            Self::Ambiguous { target, candidates } => stale_connectivity_target(
                target,
                format!(
                    "more than one schematic item identifies the target: {}",
                    candidates.join(", ")
                ),
            ),
            Self::Stale { target, reason } => stale_connectivity_target(target, reason),
        }
    }
}

fn stale_connectivity_target(
    target: impl Into<String>,
    reason: impl Into<String>,
) -> CallToolResult {
    let target = target.into();
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: target.clone(),
            reason: reason.clone(),
        },
        format!("cannot safely edit {target}: {reason}"),
    )
}

fn connectivity_write_refusal(path: &Path, error: &SexpError) -> Option<CallToolResult> {
    let reason = match error {
        SexpError::Conflict { .. } => {
            "the schematic changed after connectivity fixes were planned; reload and retry"
        }
        // Without a lock file, KiCad's API server has its own `conflict`.
        SexpError::KiCadEditorLocked {
            lock_path: Some(_), ..
        } => "KiCad owns the schematic; use a live editor mutation or close the document",
        _ => return None,
    };
    Some(stale_connectivity_target(
        path.display().to_string(),
        reason,
    ))
}

fn node_uuid(node: &SexpNode) -> Option<&str> {
    node.find("uuid")
        .and_then(|uuid| uuid.get(1))
        .and_then(SexpNode::as_str)
}

fn wire_block(content: &str, uuid: &str) -> Result<(usize, usize), ConnectivityTargetError> {
    let target = format!("wire UUID {uuid}");
    let mut matches = Vec::new();
    for (start, end) in find_direct_child_blocks(content, "kicad_sch") {
        let Ok(node) = parse_sexp(&content[start..end]) else {
            continue;
        };
        if node_uuid(&node) == Some(uuid) {
            matches.push((start, end, node.head().unwrap_or("unknown").to_owned()));
        }
    }

    match matches.as_slice() {
        [] => Err(ConnectivityTargetError::Stale {
            target,
            reason: "no top-level schematic item has that UUID".to_owned(),
        }),
        [(start, end, kind)] if kind == "wire" => Ok((*start, *end)),
        [(_, _, kind)] => Err(ConnectivityTargetError::Stale {
            target,
            reason: format!("the UUID identifies a {kind}, not a wire"),
        }),
        _ => Err(ConnectivityTargetError::Ambiguous {
            target,
            candidates: matches
                .iter()
                .map(|(start, _, kind)| format!("{kind} at byte {start}"))
                .collect(),
        }),
    }
}

fn wire_endpoint_block(
    content: &str,
    uuid: &str,
    endpoint: WireEndpoint,
) -> Result<(usize, usize), ConnectivityTargetError> {
    let (wire_start, wire_end) = wire_block(content, uuid)?;
    let wire = &content[wire_start..wire_end];
    let pts = direct_children_with_tag(wire, "wire", "pts");
    let legacy_start = direct_children_with_tag(wire, "wire", "start");
    let legacy_end = direct_children_with_tag(wire, "wire", "end");
    let target = format!("wire UUID {uuid} {} endpoint", endpoint.name());

    if pts.len() == 1 && legacy_start.is_empty() && legacy_end.is_empty() {
        let (pts_start, pts_end) = pts[0];
        let pts_source = &wire[pts_start..pts_end];
        let xy = direct_children_with_tag(pts_source, "pts", "xy");
        if xy.len() != 2 {
            return Err(ConnectivityTargetError::Stale {
                target,
                reason: format!("expected exactly two xy points, observed {}", xy.len()),
            });
        }
        let (start, end) = xy[match endpoint {
            WireEndpoint::Start => 0,
            WireEndpoint::End => 1,
        }];
        return Ok((wire_start + pts_start + start, wire_start + pts_start + end));
    }

    if pts.is_empty() && legacy_start.len() == 1 && legacy_end.len() == 1 {
        let (start, end) = match endpoint {
            WireEndpoint::Start => legacy_start[0],
            WireEndpoint::End => legacy_end[0],
        };
        return Ok((wire_start + start, wire_start + end));
    }

    Err(ConnectivityTargetError::Stale {
        target,
        reason: "wire endpoint representation is missing or structurally ambiguous".to_owned(),
    })
}

fn observed_wire_endpoint(
    content: &str,
    uuid: &str,
    endpoint: WireEndpoint,
) -> Result<(f64, f64), ConnectivityTargetError> {
    let (start, end) = wire_endpoint_block(content, uuid, endpoint)?;
    let node =
        parse_sexp(&content[start..end]).map_err(|error| ConnectivityTargetError::Stale {
            target: format!("wire UUID {uuid} {} endpoint", endpoint.name()),
            reason: error.to_string(),
        })?;
    let x = node
        .get_f64(1)
        .ok_or_else(|| ConnectivityTargetError::Stale {
            target: format!("wire UUID {uuid} {} endpoint", endpoint.name()),
            reason: "x coordinate is missing".to_owned(),
        })?;
    let y = node
        .get_f64(2)
        .ok_or_else(|| ConnectivityTargetError::Stale {
            target: format!("wire UUID {uuid} {} endpoint", endpoint.name()),
            reason: "y coordinate is missing".to_owned(),
        })?;
    Ok((x, y))
}

#[cfg(test)]
mod netlist_summary_tests {
    use super::*;
    use crate::tools::ServerConfig;
    use std::io::Write;
    use std::sync::Arc;

    /// R1 with pin 2 wired to a `power:GND` symbol, and pin 1 on a plain label.
    /// The rail is the case that used to disappear.
    const SCH: &str = include_str!("../../../copperpour-core/tests/fixtures/power_rail.kicad_sch");
    const ECC83: &str =
        include_str!("../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch");

    async fn summary(content: &str) -> serde_json::Value {
        let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        f.write_all(content.as_bytes()).unwrap();
        f.flush().unwrap();

        let ctx = ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = handle_export_netlist_summary(
            &json!({ "schematic": f.path().to_str().unwrap() }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        serde_json::from_str(text).unwrap()
    }

    fn net_of(summary: &serde_json::Value, reference: &str, pin: &str) -> String {
        summary["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["reference"] == reference)
            .expect("component present")["pins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["number"] == pin)
            .expect("pin present")["net"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// The regression: nets came from labels alone, so a pin reached only
    /// through a power symbol reported `"~"` and the rail was absent from
    /// `nets` — the summary showed every power connection as unconnected.
    #[tokio::test]
    async fn a_rail_reached_through_a_power_symbol_is_named() {
        let s = summary(SCH).await;
        assert_eq!(net_of(&s, "R1", "2"), "GND");
        assert_eq!(net_of(&s, "R1", "1"), "SIG");

        let nets: Vec<&str> = s["nets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        assert_eq!(nets, vec!["GND", "SIG"]);
        assert_eq!(s["net_count"], 2);
    }

    /// The power symbol's own pin resolves too, so `#PWR01` is not reported as
    /// a floating part.
    #[tokio::test]
    async fn the_power_symbol_pin_resolves_to_its_own_rail() {
        let s = summary(SCH).await;
        assert_eq!(net_of(&s, "#PWR01", "1"), "GND");
    }

    /// A rail with no wire on it is still a net: the symbol declares it.
    #[tokio::test]
    async fn an_unwired_power_symbol_still_declares_its_net() {
        let sch = SCH.replace(
            "(wire (pts (xy 100 103.81) (xy 100 110)) (uuid \"w1\"))",
            "",
        );
        let s = summary(&sch).await;
        assert_eq!(net_of(&s, "R1", "2"), "~");
        assert!(s["nets"].as_array().unwrap().iter().any(|n| n == "GND"));
    }

    #[tokio::test]
    async fn multi_unit_summary_reports_only_the_pins_placed_by_each_unit() {
        let result = summary(ECC83).await;
        let mut pin_sets: Vec<Vec<String>> = result["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|component| component["reference"] == "U1")
            .map(|component| {
                let mut pins: Vec<String> = component["pins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|pin| pin["number"].as_str().unwrap().to_string())
                    .collect();
                pins.sort();
                pins
            })
            .collect();
        pin_sets.sort();

        assert_eq!(
            pin_sets,
            vec![
                vec!["1".to_string(), "2".to_string(), "3".to_string()],
                vec!["4".to_string(), "5".to_string(), "9".to_string()],
                vec!["6".to_string(), "7".to_string(), "8".to_string()],
            ]
        );
    }
}

#[cfg(test)]
mod multi_unit_connectivity_tests {
    use super::*;
    use crate::tools::ServerConfig;
    use std::io::Write;
    use std::sync::Arc;

    const ECC83: &str =
        include_str!("../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch");

    #[tokio::test]
    async fn connectivity_fix_does_not_snap_to_a_pin_from_an_unplaced_unit() {
        // Unit 1 is placed at (160.02, 64.77). Applying that transform to the
        // heater unit's pin 5 invents a phantom target at (162.56, 76.20).
        // Keep a loose wire end 0.02 mm from that point: the old all-unit
        // extraction proposed a destructive snap, while the placed-unit view
        // correctly leaves it alone.
        let probe_wire = r#"
	(wire
		(pts
			(xy 162.56 76.22) (xy 170 80)
		)
		(stroke (width 0) (type default))
		(uuid "00000000-0000-4000-8000-000000000182")
	)
"#;
        let content = ECC83.replacen(
            "\t(sheet_instances",
            &format!("{probe_wire}\t(sheet_instances"),
            1,
        );
        assert_ne!(content, ECC83, "fixture insertion point changed");

        let mut schematic = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        schematic.write_all(content.as_bytes()).unwrap();
        schematic.flush().unwrap();

        let definition = tools()
            .into_iter()
            .find(|tool_def| tool_def.name == "fix_connectivity")
            .unwrap();
        let context = ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = (definition.handler)(
            &json!({
                "schematic": schematic.path().to_str().unwrap(),
                "snap_tolerance": 0.05,
                "dry_run": true
            }),
            Arc::new(context),
        )
        .await
        .unwrap();
        assert!(!result.is_error);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let response: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(response["fixes_found"], 0, "phantom pin snap: {response}");
    }
}

#[cfg(test)]
mod connectivity_edit_tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;
    use crate::tools::ServerConfig;
    use std::io::Write;
    use std::sync::Arc;

    const KICAD_STRUCTURAL_FIXTURE: &str =
        include_str!("../../../copperpour-core/tests/fixtures/structural_scans_kicad10.kicad_sch");

    fn fixture(uuid: Option<&str>, decoy: &str, labels: &str) -> String {
        let uuid = uuid
            .map(|uuid| format!("\r\n\t\t(uuid \"{uuid}\")"))
            .unwrap_or_default();
        format!(
            "(kicad_sch\r\n\t(version 20231120)\r\n{decoy}\t(wire\r\n\t\t(pts\r\n\t\t\t(xy 0 0)\r\n\t\t\t(xy 10.04 0)\r\n\t\t)\r\n\t\t(stroke (width 0) (type default)){uuid}\r\n\t)\r\n{labels})\r\n"
        )
    }

    fn label(name: &str, x: f64, uuid: &str) -> String {
        format!("\t(label \"{name}\"\r\n\t\t(at {x} 0 0)\r\n\t\t(uuid \"{uuid}\")\r\n\t)\r\n")
    }

    async fn run_fix(content: &str) -> (CallToolResult, tempfile::NamedTempFile) {
        let mut file = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        file.write_all(content.as_bytes()).unwrap();
        file.flush().unwrap();
        let context = ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = handle_fix_connectivity(
            &json!({
                "schematic": file.path().to_str().unwrap(),
                "snap_tolerance": 0.05,
                "dry_run": false
            }),
            &context,
        )
        .await
        .unwrap();
        (result, file)
    }

    use copperpour_tool_api::test_support::result_json as response;

    /// R1's pin 1 sits at `101.6 - 3.81` = `97.78999999999999`, and R2's
    /// rotated pin 2 at `120.65 + 3.81` = `124.46000000000001`. Each wire must
    /// land on the point as KiCad writes it, `97.79` and `124.46`, in the file
    /// and in the response read back from it (#766).
    #[tokio::test]
    async fn a_snap_onto_a_pin_writes_the_coordinates_kicad_writes() {
        let (result, file) = run_fix(include_str!(
            "../../../copperpour-core/tests/fixtures/written_coordinates_kicad10.kicad_sch"
        ))
        .await;
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(file.path()).unwrap();
        assert!(
            after.contains("(xy 139.7 88.9) (xy 139.7 97.79)"),
            "{after}"
        );
        assert!(
            after.contains("(xy 132.08 96.52) (xy 124.46 96.52)"),
            "{after}"
        );
        let body = response(&result);
        assert_eq!(body["fixes_found"], 2, "{body}");
        let to: Vec<String> = body["fixes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|fix| fix["to"].to_string())
            .collect();
        assert_eq!(
            to,
            [r#"{"x":139.7,"y":97.79}"#, r#"{"x":124.46,"y":96.52}"#],
            "{body}"
        );
    }

    #[tokio::test]
    async fn tab_crlf_kicad10_wire_is_edited_structurally_and_read_back() {
        let decoy = "\t(symbol\r\n\t\t(property \"decoy\" \"nested\"\r\n\t\t\t(uuid \"wire-1\")\r\n\t\t)\r\n\t\t(uuid \"symbol-1\")\r\n\t)\r\n";
        let original = fixture(Some("wire-1"), decoy, &label("N", 10.0, "label-1"));
        let (result, file) = run_fix(&original).await;

        assert!(!result.is_error, "{result:?}");
        let body = response(&result);
        assert_eq!(body["fixes_found"], 1);
        assert_eq!(body["applied"], true);
        assert_eq!(body["fixes"][0]["wire_uuid"], "wire-1");
        assert_eq!(body["fixes"][0]["endpoint"], "end");
        assert_eq!(body["fixes"][0]["to"], json!({ "x": 10.0, "y": 0.0 }));

        let committed = std::fs::read_to_string(file.path()).unwrap();
        assert!(committed.contains("\r\n\t\t\t(xy 0 0)\r\n"));
        assert!(committed.contains("\r\n\t\t\t(xy 10 0)\r\n"));
        assert!(committed.contains("(property \"decoy\" \"nested\""));
        assert_eq!(
            observed_wire_endpoint(&committed, "wire-1", WireEndpoint::End).unwrap(),
            (10.0, 0.0)
        );
    }

    #[tokio::test]
    async fn coincident_kicad_pin_and_label_are_one_snap_destination() {
        let tree = parse_sexp(KICAD_STRUCTURAL_FIXTURE).unwrap();
        let destination = (190.5, 193.04);
        assert!(extract_labels(&tree).iter().any(|label| points_coincident(
            label.x,
            label.y,
            destination.0,
            destination.1,
            1e-9
        )));
        assert!(placed_pins(&tree).into_iter().any(|(pin, transform)| {
            let endpoint = pin_endpoint(&pin, transform);
            points_coincident(endpoint.0, endpoint.1, destination.0, destination.1, 1e-9)
        }));

        let (result, file) = run_fix(KICAD_STRUCTURAL_FIXTURE).await;

        assert!(!result.is_error, "{result:?}");
        let body = response(&result);
        assert_eq!(body["fixes_found"], 1);
        assert_eq!(
            body["fixes"][0]["wire_uuid"],
            "11111111-2222-4333-8444-555555555555"
        );
        assert_eq!(body["fixes"][0]["to"], json!({ "x": 190.5, "y": 193.04 }));
        let committed = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(
            observed_wire_endpoint(
                &committed,
                "11111111-2222-4333-8444-555555555555",
                WireEndpoint::Start,
            )
            .unwrap(),
            destination
        );
    }

    #[tokio::test]
    async fn wire_without_uuid_is_a_stale_refusal_and_does_not_write() {
        let original = fixture(None, "", &label("N", 10.0, "label-1"));
        let (result, file) = run_fix(&original).await;

        assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), original);
    }

    #[tokio::test]
    async fn two_distinct_snap_destinations_are_refused_without_writing() {
        let labels = format!(
            "{}{}",
            label("LEFT", 10.0, "label-1"),
            label("RIGHT", 10.08, "label-2")
        );
        let original = fixture(Some("wire-1"), "", &labels);
        let (result, file) = run_fix(&original).await;

        assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), original);
    }

    #[tokio::test]
    async fn reciprocal_wire_endpoints_coalesce_to_one_observed_connection() {
        let original = "(kicad_sch\r\n\t(version 20231120)\r\n\t(wire\r\n\t\t(pts (xy 0 0) (xy 10 0))\r\n\t\t(uuid \"wire-a\")\r\n\t)\r\n\t(wire\r\n\t\t(pts (xy 10.04 0) (xy 20 0))\r\n\t\t(uuid \"wire-b\")\r\n\t)\r\n)\r\n";
        let (result, file) = run_fix(original).await;

        assert!(!result.is_error, "{result:?}");
        let body = response(&result);
        assert_eq!(body["fixes_found"], 1);
        assert_eq!(body["fixes"][0]["wire_uuid"], "wire-b");
        assert_eq!(body["fixes"][0]["to"], json!({ "x": 10.0, "y": 0.0 }));

        let committed = std::fs::read_to_string(file.path()).unwrap();
        let left = observed_wire_endpoint(&committed, "wire-a", WireEndpoint::End).unwrap();
        let right = observed_wire_endpoint(&committed, "wire-b", WireEndpoint::Start).unwrap();
        assert_eq!(left, right);
    }

    #[test]
    fn duplicate_top_level_uuid_is_a_stale_refusal() {
        let content = "(kicad_sch\n  (wire (start 0 0) (end 1 0) (uuid \"dup\"))\n  (wire (start 2 0) (end 3 0) (uuid \"dup\"))\n)";
        let error = wire_endpoint_block(content, "dup", WireEndpoint::Start).unwrap_err();
        assert!(matches!(&error, ConnectivityTargetError::Ambiguous { .. }));
        assert_eq!(
            extract_error_kind(&error.into_result()).as_deref(),
            Some("stale_target")
        );
    }

    #[test]
    fn uuid_on_wrong_item_kind_is_stale() {
        let content =
            "(kicad_sch\n  (junction (at 1 2) (diameter 0) (color 0 0 0 0) (uuid \"not-wire\"))\n)";
        let error = wire_endpoint_block(content, "not-wire", WireEndpoint::Start).unwrap_err();
        assert!(matches!(error, ConnectivityTargetError::Stale { .. }));
    }

    #[test]
    fn legacy_endpoint_keeps_its_structural_tag() {
        let content = "(kicad_sch\n  (wire (start 1 2) (end 3 4) (uuid \"legacy\"))\n)";
        let (start, end) = wire_endpoint_block(content, "legacy", WireEndpoint::End).unwrap();
        assert_eq!(&content[start..end], "(end 3 4)");
        assert_eq!(
            observed_wire_endpoint(content, "legacy", WireEndpoint::End).unwrap(),
            (3.0, 4.0)
        );
    }

    #[test]
    fn stale_revision_maps_to_structured_refusal() {
        let path = Path::new("design.kicad_sch");
        let error = SexpError::Conflict {
            path: path.to_path_buf(),
        };
        let result = connectivity_write_refusal(path, &error).unwrap();
        assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
        let open = |lock_path| SexpError::KiCadEditorLocked {
            path: path.to_path_buf(),
            lock_path,
            inspection_error: None,
        };
        assert!(connectivity_write_refusal(path, &open(Some("lock".into()))).is_some());
        assert!(connectivity_write_refusal(path, &open(None)).is_none());
    }
}

// ─── Project-root detection for ERC ───────────────────────────────────────────

/// The root schematic of the project that owns `file` as a sub-sheet, if any.
///
/// `kicad-cli` treats whatever file it is handed as the root of the hierarchy
/// and looks for a `.kicad_pro` named after it. A sub-sheet has no such file,
/// so the project's `sym-lib-table` is never read and every symbol from a
/// project library comes back as an unknown library. Those violations describe
/// the invocation rather than the design, and the obvious remedy — registering
/// the library again — is the wrong one, so the case is worth naming.
///
/// Returns `None` for a proven root or a loose schematic with no project
/// candidate. Unproven or ambiguous ownership is a structured conflict.
fn owning_project_root(file: &Path) -> Result<Option<PathBuf>, crate::tools::SchematicTargetError> {
    Ok(
        crate::tools::resolve_schematic_ownership(file)?.and_then(|ownership| {
            (!same_file(&ownership.root_schematic, file)).then_some(ownership.root_schematic)
        }),
    )
}

/// The refusal for a file under a top-level sheet other than the schematic
/// named after its project. kicad-cli takes the project from the name of the
/// file it is handed and, up to 10.0.6, loads that file's hierarchy alone
/// (`EESCHEMA_HELPERS::LoadSchematic`), so no file it can be handed checks
/// this one with its project. Ownership errors are left to
/// [`owning_project_root`].
fn under_another_top_level_sheet(file: &Path) -> Option<CallToolResult> {
    let ownership = crate::tools::resolve_schematic_ownership(file).ok()??;
    let project = ownership.editor_schematic();
    if same_file(&ownership.root_schematic, &project) {
        return None;
    }
    let reason = format!(
        "{} is under the top-level sheet {}, not {}; kicad-cli takes the project from the \
         name of the file it is handed and checks that file's hierarchy, so ERC cannot check \
         it with its project. Run ERC from eeschema",
        file.display(),
        ownership.root_schematic.display(),
        project.display()
    );
    Some(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::UnsupportedCapability {
            capability: "erc_of_another_top_level_sheet".to_string(),
            kicad_version: None,
        },
        reason,
    ))
}

/// Path equality that survives `.\foo` versus `foo` and case-insensitive
/// filesystems. Falls back to a literal comparison for paths that do not exist.
fn same_file(a: &Path, b: &Path) -> bool {
    crate::tools::canonical_or_raw(a) == crate::tools::canonical_or_raw(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    use copperpour_tool_api::test_support::test_ctx as render_ctx;

    #[tokio::test]
    async fn direct_run_erc_rejects_malformed_options_instead_of_defaulting() {
        let dir = TempDir::new().unwrap();
        let schematic = dir.path().join("sheet.kicad_sch");
        let source =
            include_bytes!("../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch");
        std::fs::write(&schematic, source).unwrap();
        let mut ctx = render_ctx();
        ctx.config.kicad_cli = dir.path().join("absent-cli").display().to_string();
        for (field, value) in [
            ("severity", json!("errors")),
            ("severity", json!(null)),
            ("output", json!(42)),
            ("output", json!(null)),
            ("live_schematic", json!("yes")),
        ] {
            let args = json!({"schematic": schematic, (field): value});
            let result = handle_run_erc(&args, &ctx).await.unwrap();
            let body = copperpour_tool_api::test_support::result_json(&result);
            assert!(result.is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
        }
        assert_eq!(std::fs::read(schematic).unwrap(), source);
    }

    #[tokio::test]
    async fn render_png_refuses_an_out_of_range_width() {
        let result = handle_render_png(
            &json!({ "schematic": "unused.kicad_sch", "width_px": 9000 }),
            &render_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text");
        };
        assert!(text.contains("width_px"), "{text}");
    }

    #[tokio::test]
    async fn compare_without_a_baseline_is_an_explicit_result_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sch = dir.path().join("fresh.kicad_sch");
        std::fs::write(&sch, "(kicad_sch)").unwrap();
        let result = handle_baseline_compare(
            &json!({ "schematic": sch.to_string_lossy() }),
            &render_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "no-baseline is a state, not a failure");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text");
        };
        let response: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(response["status"], "no_baseline");
    }

    #[test]
    fn baseline_paths_live_under_the_projects_state_dir() {
        let (png, meta) = baseline_paths(std::path::Path::new("C:/proj/amp.kicad_sch")).unwrap();
        assert!(
            png.to_string_lossy()
                .replace('\\', "/")
                .ends_with(".copperpour/baselines/amp.png")
        );
        assert!(meta.to_string_lossy().ends_with("amp.json"));
    }

    /// A root sheet holding one sub-sheet reference. The `(sheet …)` block is
    /// shaped the way KiCad 10 writes one — trimmed to the fields the loader
    /// reads.
    fn root_with_child(dir: &Path, root: &str, child_file: &str) -> PathBuf {
        let path = dir.join(root);
        std::fs::write(
            &path,
            format!(
                r#"(kicad_sch
	(version 20250610)
	(generator "copperpour")
	(generator_version "10.0")
	(uuid "00000000-0000-4000-8000-000000000001")
	(paper "A4")
	(sheet
		(at 40 50)
		(size 80 25)
		(uuid "00000000-0000-4000-8000-000000000002")
		(property "Sheetname" "Child"
			(at 40 49.365 0)
		)
		(property "Sheetfile" "{child_file}"
			(at 40 75.635 0)
		)
	)
	(sheet_instances
		(path "/" (page "1"))
	)
)
"#
            ),
        )
        .unwrap();
        path
    }

    fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    fn blank(dir: &Path, name: &str) -> PathBuf {
        write(dir, name, &crate::tools::blank_schematic_template())
    }

    #[test]
    fn child_sheet_resolves_to_its_project_root() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "proj.kicad_pro", "{}");
        let root = root_with_child(tmp.path(), "proj.kicad_sch", "child.kicad_sch");
        let child = blank(tmp.path(), "child.kicad_sch");

        assert_eq!(owning_project_root(&child).unwrap(), Some(root));
    }

    #[test]
    fn a_root_of_its_own_is_left_alone() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "proj.kicad_pro", "{}");
        let root = root_with_child(tmp.path(), "proj.kicad_sch", "child.kicad_sch");
        blank(tmp.path(), "child.kicad_sch");

        assert_eq!(owning_project_root(&root).unwrap(), None);
    }

    #[test]
    fn a_sheet_belonging_to_no_project_is_left_alone() {
        let tmp = TempDir::new().unwrap();
        let loose = blank(tmp.path(), "loose.kicad_sch");

        assert_eq!(owning_project_root(&loose).unwrap(), None);
    }

    /// The refusal is a structured `invalid_argument` naming `schematic`, so a
    /// caller can react by retrying against the root the message names — the
    /// convention `mcp/error.rs` asks for on anything an LLM might branch on.
    #[tokio::test]
    async fn the_sub_sheet_refusal_is_structured_and_names_the_field() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "proj.kicad_pro", "{}");
        root_with_child(tmp.path(), "proj.kicad_sch", "child.kicad_sch");
        let child = blank(tmp.path(), "child.kicad_sch");

        let ctx = crate::tools::ToolContext::new(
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
        let result = handle_run_erc(
            &serde_json::json!({ "schematic": child.display().to_string() }),
            &ctx,
        )
        .await
        .expect("a refusal is a tool error, not a transport error");

        assert!(result.is_error);
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text content, got {other:?}"),
        };
        let output: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(output["error"]["kind"], "invalid_argument");
        assert_eq!(output["error"]["field"], "schematic");
        assert!(
            output["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("proj.kicad_sch")
        );
    }

    /// Sitting beside a project is not the same as belonging to it — the file
    /// has to appear in the sheet tree.
    #[test]
    fn unrelated_neighbour_returns_ownership_conflict() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "proj.kicad_pro", "{}");
        root_with_child(tmp.path(), "proj.kicad_sch", "child.kicad_sch");
        blank(tmp.path(), "child.kicad_sch");
        let stranger = blank(tmp.path(), "stranger.kicad_sch");

        let result = owning_project_root(&stranger)
            .unwrap_err()
            .into_tool_result();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("conflict")
        );
    }

    #[test]
    fn sibling_project_does_not_bypass_erc_ownership_conflict() {
        let directory = TempDir::new().unwrap();
        let (outer, _) = crate::test_support::native_project(directory.path());
        let (inner, _) = crate::test_support::native_project(&directory.path().join("nested"));
        let content = std::fs::read_to_string(&outer).unwrap();
        std::fs::write(
            &outer,
            content.replace(
                "\"ampli_ht.kicad_sch\"",
                "\"nested/complex_hierarchy.kicad_sch\"",
            ),
        )
        .unwrap();
        let result = owning_project_root(&inner).unwrap_err().into_tool_result();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("conflict")
        );
    }

    /// A sheet cycle must not hang the walk.
    #[test]
    fn a_reference_cycle_terminates() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "proj.kicad_pro", "{}");
        root_with_child(tmp.path(), "proj.kicad_sch", "a.kicad_sch");
        root_with_child(tmp.path(), "a.kicad_sch", "proj.kicad_sch");
        let stranger = blank(tmp.path(), "stranger.kicad_sch");

        let result = owning_project_root(&stranger)
            .unwrap_err()
            .into_tool_result();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("conflict")
        );
    }

    #[test]
    fn png_write_refusal_types_the_output_kinds_and_reports_the_rest() {
        use std::io::{Error, ErrorKind};
        let output = Path::new("renders/sheet.png");
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::NotADirectory,
            ErrorKind::IsADirectory,
            ErrorKind::AlreadyExists,
            ErrorKind::ReadOnlyFilesystem,
            ErrorKind::NotFound,
            ErrorKind::InvalidFilename,
        ] {
            let result = png_write_refusal(output, Error::from(kind)).unwrap();
            let body = copperpour_tool_api::test_support::result_json(&result);
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{kind:?}: {body}"
            );
            assert_eq!(body["error"]["field"], "output", "{kind:?}: {body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("Choose an output path in a writable directory"),
                "{kind:?}: {body}"
            );
        }
        let error = png_write_refusal(output, Error::from(ErrorKind::StorageFull)).unwrap_err();
        assert_eq!(
            error.downcast_ref::<Error>().map(Error::kind),
            Some(ErrorKind::StorageFull)
        );
    }
}

#[cfg(test)]
mod erc_response_tests {
    use super::*;

    const AFFECTED_REPORT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_6.json"
    );

    /// KiCad 10.0.6's own ERC JSON for the `single_pin_nets` hierarchy, with
    /// the version it claims swapped so one fixture covers both sides of the
    /// gate. See `tests/fixtures/erc_coordinate_scale.README.md`.
    fn erc_report(kicad_version: Option<&str>) -> cli::ErcReport {
        let mut raw: serde_json::Value = serde_json::from_str(AFFECTED_REPORT).unwrap();
        match kicad_version {
            Some(version) => raw["kicad_version"] = json!(version),
            None => {
                raw.as_object_mut().unwrap().remove("kicad_version");
            }
        }
        cli::parse_erc_json(&raw).unwrap()
    }

    /// A caller reading `x`/`y` gets a location it can find on the sheet, and
    /// the response says on which side of kicad#25582 that number was made.
    #[test]
    fn the_response_states_what_its_coordinates_are_worth() {
        let response = erc_response(&erc_report(Some("10.0.6")), "warning");

        assert_eq!(response["coordinates"]["status"], "corrected");
        assert_eq!(response["coordinates"]["kicad_version"], "10.0.6");
        assert_eq!(response["coordinates"]["scale_applied"], 100.0);

        let first = &response["violations"][0];
        // KiCad's own text report of this run: `@(69.85 mm, 180.34 mm)`.
        assert_eq!(first["x"], 69.85);
        assert_eq!(first["y"], 180.34);
        assert_eq!(first["items"][0]["x"], 69.85);
        assert!(first["items"][0]["kicad_reported_x"].is_null());
    }

    /// Withholding has to be visible in the response, not just in the parse:
    /// no `x`/`y` anywhere, and KiCad's own number under a name that cannot be
    /// mistaken for a location.
    #[test]
    fn a_withheld_coordinate_leaves_no_location_in_the_response() {
        let response = erc_response(&erc_report(None), "warning");

        assert_eq!(response["coordinates"]["status"], "withheld");
        assert!(response["coordinates"]["scale_applied"].is_null());
        assert!(response["coordinates"]["kicad_version"].is_null());

        for violation in response["violations"].as_array().unwrap() {
            assert!(violation["x"].is_null() && violation["y"].is_null());
            assert_eq!(
                violation["kicad_reported_x"],
                violation["items"][0]["kicad_reported_x"]
            );
            for item in violation["items"].as_array().unwrap() {
                assert!(item["x"].is_null() && item["y"].is_null());
                assert!(item["kicad_reported_x"].is_number());
                assert!(item["kicad_reported_y"].is_number());
            }
        }
        assert_eq!(
            response["violations"][0]["items"][0]["kicad_reported_x"],
            0.6985
        );
    }

    /// The `output` file is the copy that leaves Copperpour, so it carries the
    /// same disclosure the response does. Writing the violation array alone
    /// put corrected — or withheld — coordinates in a file with nothing
    /// saying which.
    #[tokio::test]
    async fn the_output_file_carries_the_coordinate_provenance() {
        let project = tempfile::TempDir::new().unwrap();
        let control = tempfile::TempDir::new().unwrap();
        let schematic = project.path().join("board.kicad_sch");
        std::fs::write(&schematic, "(kicad_sch)").unwrap();
        let written = project.path().join("violations.json");

        // `sch erc --output <path>` puts the report path in $4; the fake CLI
        // writes an affected-version report there and exits.
        let report = r#"{"kicad_version":"10.0.6","sheets":[{"path":"/","violations":[{"description":"Pin not connected","items":[{"description":"Symbol R1 Pin 1","pos":{"x":1.0033,"y":1.0414}}],"severity":"error","type":"pin_not_connected"}]}]}"#;
        let cli = crate::tools::cli::test_support::write_script(
            control.path(),
            "fake-kicad-cli",
            &format!("#!/bin/sh\nprintf '%s' '{report}' > \"$4\"\nexit 0\n"),
            &format!("@echo off\r\n> \"%~4\" echo {report}\r\nexit /b 0\r\n"),
        );

        let ctx = crate::tools::ToolContext::new(
            crate::tools::ServerConfig {
                kicad_cli: cli.to_str().unwrap().to_string(),
                ..Default::default()
            },
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );

        handle_run_erc(
            &json!({
                "schematic": schematic.display().to_string(),
                "output": written.display().to_string(),
            }),
            &ctx,
        )
        .await
        .expect("the fake CLI reports one violation");

        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&written).unwrap()).unwrap();
        assert_eq!(file["coordinates"]["status"], "corrected");
        assert_eq!(file["coordinates"]["scale_applied"], 100.0);
        assert_eq!(file["violations"][0]["x"], 100.33);
        assert_eq!(file["violations"][0]["items"][0]["y"], 104.14);
    }

    /// The severity filter and the counts beside it are unchanged by any of
    /// this. `kicad-cli` printed "Found 11 violations" for this run, and its
    /// text report lists 3 errors and 8 warnings.
    #[test]
    fn the_counts_and_the_severity_filter_are_unchanged() {
        let all = erc_response(&erc_report(Some("10.0.6")), "warning");
        assert_eq!(all["total"], 11);
        assert_eq!(all["errors"], 3);
        assert_eq!(all["warnings"], 8);

        let errors_only = erc_response(&erc_report(Some("10.0.6")), "error");
        assert_eq!(errors_only["total"], 3);
        assert_eq!(errors_only["warnings"], 0);
    }

    /// A bare filename's parent is empty: the file goes in the working
    /// directory, so the output check must pass it.
    #[test]
    fn a_bare_output_filename_passes_the_parent_check() {
        assert!(erc_output_refusal(Path::new("erc.json")).unwrap().is_none());
    }
}

#[cfg(test)]
mod image_content_tests {
    use super::*;
    use crate::mcp::protocol::ToolContent;

    /// With an image the report comes first as JSON text, without the bytes,
    /// and the image follows as its own block; without one only the report.
    #[test]
    fn a_png_is_an_image_block_not_a_json_string() {
        let report = json!({ "rendered": "/tmp/x.png", "width_px": 2 });
        let png = [0x89, b'P', b'N', b'G'];

        let with = json_with_png(&report, Some(&png));
        assert!(!with.is_error);
        let [
            ToolContent::Text { text },
            ToolContent::Image { data, mime_type },
        ] = &with.content[..]
        else {
            panic!("expected text then image, got {:?}", with.content);
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(text).unwrap(),
            report
        );
        assert_eq!(mime_type, "image/png");
        use base64::Engine as _;
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap(),
            png
        );

        let without = json_with_png(&report, None);
        assert!(matches!(&without.content[..], [ToolContent::Text { .. }]));
    }
}

#[cfg(all(test, unix))]
mod child_sheet_tests;

#[cfg(test)]
mod spice_netlist_tests {
    use crate::tools::ServerConfig;
    use crate::tools::cli::test_support::{noop_cli, write_script};
    use copperpour_tool_api::test_support::{core_fixture, result_json, served_call};
    use serde_json::{Value, json};
    use std::path::Path;

    /// `generate_netlist` in `format` with `cli`: whether it failed, and its reply.
    async fn generate(cli: &Path, format: &str, output: &Path) -> (bool, Value) {
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: cli.display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let args = json!({ "schematic": "any.kicad_sch", "output": output, "format": format });
        let result = served_call(&handler, "generate_netlist", args).await;
        (result.is_error, result_json(&result))
    }

    /// The netlists are KiCad's own. In `flattened`, KiCad names the models of
    /// four diodes the same way (`DU1 <net> <net> __U1`): those have one.
    /// `hierarchy` is a `.subckt` with a port line for each hierarchical label.
    #[tokio::test]
    async fn a_spice_netlist_lists_the_parts_without_a_model() {
        for (name, format, references) in [
            ("worked_example", "spice", json!(["SW1", "MK1", "U1"])),
            ("flattened", "spice", json!(["U7", "U5", "U6", "U8"])),
            ("sparse", "spice", json!([])),
            ("hierarchy", "spicemodel", json!(["U1"])),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let netlist = dir.path().join("kicad.spice");
            let saved = core_fixture(format!("spice_netlist_kicad10/{name}.{format}"));
            std::fs::copy(saved, &netlist).unwrap();
            let cli = write_script(
                dir.path(),
                "fake-kicad-cli",
                &format!("#!/bin/sh\ncat '{}' > \"$5\"\n", netlist.display()),
                &format!("@type \"{}\" > \"%~5\"\r\n", netlist.display()),
            );
            let output = dir.path().join("out.net");
            let (is_error, body) = generate(&cli, format, &output).await;
            assert!(!is_error, "{name}: {body}");
            assert_eq!(body["unmodeled_references"], references, "{name}");

            let (_, body) = generate(&cli, "kicad", &output).await;
            assert_eq!(body, json!({ "exported": output, "format": "kicad" }));
        }
    }

    #[tokio::test]
    async fn a_spice_netlist_that_is_not_there_is_not_reported_as_fully_modeled() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("out.spice");
        for format in ["spice", "spicemodel"] {
            let (is_error, body) = generate(&noop_cli(dir.path()), format, &output).await;
            assert!(is_error, "{format}: {body}");
            assert_eq!(body["error"]["kind"], "handler_error", "{body}");
            let message = body["message"].as_str().unwrap();
            assert!(message.contains("out.spice cannot be read"), "{body}");
            assert!(!output.exists());
        }
    }
}

#[cfg(test)]
mod svg_output_filename_tests {
    use super::*;

    use crate::tools::ServerConfig;

    const ROOT_SCH: &str =
        include_str!("../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch");

    /// A fake `kicad-cli sch export svg` that writes what KiCad writes for a
    /// root sheet with one child named `Child`: `<stem>.svg` and
    /// `<stem>-Child.svg` in the `--output` directory (the suffix is the
    /// sheet's Sheetname property, measured on kicad-cli 10.0.8). Each file
    /// carries the input path so two exports are tellable apart, unless the
    /// test supplies `root.svg` beside the executable as recorded CLI output.
    fn svg_cli(dir: &Path, child_sheet: bool) -> PathBuf {
        let child_unix = if child_sheet {
            "printf 'CHILD %s' \"$last\" > \"$out/$stem-Child.svg\"\n"
        } else {
            ""
        };
        let child_windows = if child_sheet {
            "echo CHILD !last!> \"!out!\\!stem!-Child.svg\"\r\n"
        } else {
            ""
        };
        crate::tools::cli::test_support::write_script(
            dir,
            "fake-kicad-cli",
            &format!(
                "#!/bin/sh\nout=\"\"\nprev=\"\"\nfor a in \"$@\"; do\n  if [ \"$prev\" = \"--output\" ]; then out=\"$a\"; fi\n  prev=\"$a\"\ndone\nfor last; do :; done\nstem=$(basename \"$last\" .kicad_sch)\nfixture=\"$(dirname \"$0\")/root.svg\"\nif [ -f \"$fixture\" ]; then\n  cp \"$fixture\" \"$out/$stem.svg\" || exit 1\nelse\n  printf 'ROOT %s' \"$last\" > \"$out/$stem.svg\"\nfi\n{child_unix}exit 0\n"
            ),
            &format!(
                "@echo off\r\nsetlocal enabledelayedexpansion\r\nset \"script_dir=%~dp0\"\r\nset prev=\r\nset last=\r\n:loop\r\nif \"%~1\"==\"\" goto done\r\nif \"!prev!\"==\"--output\" set out=%~1\r\nset prev=%~1\r\nset last=%~1\r\nshift\r\ngoto loop\r\n:done\r\nfor %%F in (\"!last!\") do set stem=%%~nF\r\nif exist \"!script_dir!root.svg\" (\r\ncopy /y \"!script_dir!root.svg\" \"!out!\\!stem!.svg\" >nul || exit /b 1\r\n) else (\r\necho ROOT !last!> \"!out!\\!stem!.svg\"\r\n)\r\n{child_windows}exit /b 0\r\n"
            ),
        )
    }

    async fn served_visual_tool(
        kicad_cli: &Path,
        tool: &str,
        arguments: serde_json::Value,
    ) -> (bool, serde_json::Value) {
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: kicad_cli.display().to_string(),
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("successful JSON-RPC response");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        (
            result["isError"].as_bool().expect("tool returns isError"),
            serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}")),
        )
    }

    async fn served_export(kicad_cli: &Path, schematic: &Path, output: &Path) -> serde_json::Value {
        served_visual_tool(
            kicad_cli,
            "export_schematic_svg",
            json!({"schematic": schematic, "output": output}),
        )
        .await
        .1
    }

    fn write_schematic(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, ROOT_SCH).unwrap();
        path
    }

    #[tokio::test]
    async fn render_png_rasterization_refusal_preserves_output() {
        let dir = tempfile::tempdir().unwrap();
        let cli = svg_cli(dir.path(), false);
        let schematic = write_schematic(dir.path(), "sample.kicad_sch");
        let output = dir.path().join("sample.png");
        let previous = b"existing output";
        std::fs::write(&output, previous).unwrap();
        let (is_error, body) = served_visual_tool(
            &cli,
            "render_schematic_png",
            json!({"schematic": schematic, "output": output}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], "render_schematic_png", "{body}");
        let reason = body["error"]["reasons"][0].as_str().unwrap();
        assert!(
            reason.contains("sample.kicad_sch") && reason.contains("SVG did not parse"),
            "{body}"
        );
        assert_eq!(std::fs::read(output).unwrap(), previous);
        assert_eq!(std::fs::read_to_string(schematic).unwrap(), ROOT_SCH);
    }

    /// The text overlap sheet, and a kicad-cli that exports KiCad's plot of it.
    fn text_overlap_sheet(dir: &Path) -> (PathBuf, PathBuf) {
        let schematic = dir.join("text_overlap_kicad10.kicad_sch");
        std::fs::write(
            &schematic,
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/text_overlap_kicad10.kicad_sch"
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("root.svg"),
            include_bytes!("../../../copperpour-core/tests/fixtures/text_overlap_kicad10.svg"),
        )
        .unwrap();
        (svg_cli(dir, false), schematic)
    }

    /// `VBUS_SENSE` is drawn from x 85.31 to 96.86, so most of it is inside a
    /// region ending at 95, and `NRST_CH347` from 51.20 to 62.69, mostly outside
    /// one starting at 60. The region also starts above the sheet.
    #[tokio::test]
    async fn render_png_region_keeps_the_text_mostly_inside_it_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (cli, schematic) = text_overlap_sheet(dir.path());
        let output = dir.path().join("region.png");
        let (is_error, body) = served_visual_tool(
            &cli,
            "render_schematic_png",
            json!({
                "schematic": schematic, "output": output, "width_px": 1000,
                "region": {"x_min": 60, "y_min": -5, "x_max": 95, "y_max": 60}
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(
            body["region"],
            json!({"x_min": 60.0, "y_min": 0.0, "x_max": 97.062, "y_max": 60.0}),
            "{body}"
        );
        // 60 mm of height at 1000 px for 37.062 mm.
        assert_eq!(
            (&body["width_px"], &body["height_px"]),
            (&json!(1000), &json!(1619))
        );
        assert!(std::fs::read(output).unwrap().starts_with(b"\x89PNG"));
    }

    #[tokio::test]
    async fn render_png_refuses_a_region_the_sheet_cannot_give() {
        let dir = tempfile::tempdir().unwrap();
        let (cli, schematic) = text_overlap_sheet(dir.path());
        let output = dir.path().join("region.png");
        for (region, reason) in [
            ([10.0, 10.0, 10.5, 20.0], "x_max must be at least 1 mm more"),
            ([400.0, 10.0, 410.0, 20.0], "outside the 297.0 x 210.0 mm"),
            ([10.0, 0.0, 11.0, 200.0], "would be 320000 px tall"),
        ] {
            let [x_min, y_min, x_max, y_max] = region;
            let (is_error, body) = served_visual_tool(
                &cli,
                "render_schematic_png",
                json!({
                    "schematic": schematic, "output": output,
                    "region": {"x_min": x_min, "y_min": y_min, "x_max": x_max, "y_max": y_max}
                }),
            )
            .await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "region", "{body}");
            assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
            assert!(!output.exists());
        }
    }

    async fn set_baseline(dir: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let (cli, schematic) = text_overlap_sheet(dir);
        let (is_error, body) = served_visual_tool(
            &cli,
            "set_visual_baseline",
            json!({"schematic": schematic, "width_px": 128}),
        )
        .await;
        assert!(!is_error, "{body}");
        let (png, metadata) = baseline_paths(&schematic).unwrap();
        (cli, schematic, png, metadata)
    }

    async fn assert_baseline_rasterization_refused(tool: &str) {
        let dir = tempfile::tempdir().unwrap();
        let (cli, schematic, png, metadata) = set_baseline(dir.path()).await;
        std::fs::remove_file(dir.path().join("root.svg")).unwrap();
        let before = [&schematic, &png, &metadata].map(|path| std::fs::read(path).unwrap());

        let (is_error, body) =
            served_visual_tool(&cli, tool, json!({"schematic": schematic})).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], tool, "{body}");
        let reason = body["error"]["reasons"][0].as_str().unwrap();
        assert!(
            reason.contains(&copperpour_sexp::paths::display_path(&schematic)),
            "{body}"
        );
        assert!(
            reason
                .split_once("SVG did not parse: ")
                .is_some_and(|(_, detail)| !detail.is_empty()),
            "{body}"
        );
        assert_eq!(
            [&schematic, &png, &metadata].map(|path| std::fs::read(path).unwrap()),
            before
        );
    }

    #[tokio::test]
    async fn set_baseline_rasterization_refusal_preserves_files() {
        assert_baseline_rasterization_refused("set_visual_baseline").await;
    }

    #[tokio::test]
    async fn compare_baseline_rasterization_refusal_preserves_files() {
        assert_baseline_rasterization_refused("compare_visual_baseline").await;
    }

    async fn assert_baseline_width_refused(width: Option<u64>) {
        let dir = tempfile::tempdir().unwrap();
        let (cli, schematic, png, metadata) = set_baseline(dir.path()).await;
        let mut damaged: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&metadata).unwrap()).unwrap();
        assert_eq!(damaged["width_px"], 128);
        match width {
            Some(width) => damaged["width_px"] = json!(width),
            None => {
                damaged.as_object_mut().unwrap().remove("width_px");
            }
        }
        let damaged = serde_json::to_vec(&damaged).unwrap();
        assert_baseline_metadata_refused(&cli, &schematic, &png, &metadata, &damaged, "width_px")
            .await;
    }

    async fn assert_baseline_metadata_refused(
        cli: &Path,
        schematic: &Path,
        png: &Path,
        metadata: &Path,
        damaged: &[u8],
        diagnostic: &str,
    ) {
        let source = std::fs::read(schematic).unwrap();
        let baseline = std::fs::read(png).unwrap();
        std::fs::write(metadata, damaged).unwrap();

        let (is_error, body) = served_visual_tool(
            cli,
            "compare_visual_baseline",
            json!({"schematic": schematic}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert_eq!(
            body["error"]["path"],
            copperpour_sexp::paths::display_path(metadata),
            "{body}"
        );
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains(diagnostic),
            "{body}"
        );
        assert_eq!(std::fs::read(png).unwrap(), baseline);
        assert_eq!(std::fs::read(metadata).unwrap(), damaged);
        assert_eq!(std::fs::read(schematic).unwrap(), source);
    }

    #[tokio::test]
    async fn compare_baseline_refuses_missing_width_without_touching_files() {
        assert_baseline_width_refused(None).await;
    }

    #[tokio::test]
    async fn compare_baseline_refuses_a_width_that_would_truncate() {
        assert_baseline_width_refused(Some(u64::from(u32::MAX) + 129)).await;
    }

    #[tokio::test]
    async fn compare_baseline_refuses_zero_width() {
        assert_baseline_width_refused(Some(0)).await;
    }

    #[tokio::test]
    async fn compare_baseline_refuses_width_above_set_limit() {
        assert_baseline_width_refused(Some(4097)).await;
    }

    #[tokio::test]
    async fn compare_baseline_refuses_invalid_json_without_touching_files() {
        let dir = tempfile::tempdir().unwrap();
        let (cli, schematic, png, metadata) = set_baseline(dir.path()).await;
        assert_baseline_metadata_refused(
            &cli,
            &schematic,
            &png,
            &metadata,
            b"{bad json}",
            "key must be a string",
        )
        .await;
    }

    #[tokio::test]
    async fn compare_baseline_refuses_undecodable_png_without_touching_files() {
        let dir = tempfile::tempdir().unwrap();
        let (cli, schematic, png, metadata) = set_baseline(dir.path()).await;
        let args = json!({"schematic": schematic});
        let (is_error, body) =
            served_visual_tool(&cli, "compare_visual_baseline", args.clone()).await;
        assert!(!is_error, "{body}");
        assert_eq!(body["status"], "PASS", "{body}");
        assert_eq!(body["changed_pixels"], 0, "{body}");

        let baseline_meta = std::fs::read(&metadata).unwrap();
        let damaged = b"not an image";
        std::fs::write(&png, damaged).unwrap();

        let (is_error, body) = served_visual_tool(&cli, "compare_visual_baseline", args).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert_eq!(
            body["error"]["path"],
            copperpour_sexp::paths::display_path(&png),
            "{body}"
        );
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains("before image did not decode"), "{body}");
        assert_eq!(std::fs::read(png).unwrap(), damaged);
        assert_eq!(std::fs::read(metadata).unwrap(), baseline_meta);
    }

    /// The issue's core case: `output` names a file, and that file — not one
    /// named after the schematic — is what lands on disk and in the response,
    /// exactly as `export_schematic_pdf` already behaves. The child sheet
    /// keeps kicad-cli's `<root>-<sheet>` convention under the caller's stem,
    /// and every file written is reported.
    #[tokio::test]
    async fn the_requested_filename_is_the_exported_file() {
        let dir = tempfile::tempdir().unwrap();
        let cli = svg_cli(dir.path(), true);
        let schematic = write_schematic(dir.path(), "single_pin_nets.kicad_sch");
        let out = dir.path().join("out");
        let output = out.join("MyBoard.svg");

        let body = served_export(&cli, &schematic, &output).await;

        assert_eq!(body["exported"], output.display().to_string(), "{body}");
        assert_eq!(
            body["files"],
            json!([
                output.display().to_string(),
                out.join("MyBoard-Child.svg").display().to_string()
            ]),
            "{body}"
        );
        assert!(
            std::fs::read_to_string(&output)
                .unwrap()
                .starts_with("ROOT ")
        );
        assert!(
            std::fs::read_to_string(out.join("MyBoard-Child.svg"))
                .unwrap()
                .starts_with("CHILD ")
        );
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["MyBoard-Child.svg", "MyBoard.svg"]);
    }

    /// A single-sheet export behaves exactly like the PDF neighbour: one
    /// file, the requested name, nothing else.
    #[tokio::test]
    async fn a_single_sheet_export_writes_only_the_requested_file() {
        let dir = tempfile::tempdir().unwrap();
        let cli = svg_cli(dir.path(), false);
        let schematic = write_schematic(dir.path(), "leaf.kicad_sch");
        let output = dir.path().join("named").join("Sheet.svg");

        let body = served_export(&cli, &schematic, &output).await;

        assert_eq!(body["exported"], output.display().to_string(), "{body}");
        assert_eq!(
            body["files"],
            json!([output.display().to_string()]),
            "{body}"
        );
        assert!(output.is_file());
        assert!(!dir.path().join("named").join("leaf.svg").exists());
    }

    /// The collision the issue names: two schematics sharing a stem, exported
    /// into one directory under different names, must both survive.
    #[tokio::test]
    async fn two_same_stem_schematics_keep_both_named_exports() {
        let dir = tempfile::tempdir().unwrap();
        let cli = svg_cli(dir.path(), false);
        let first_dir = dir.path().join("first");
        let second_dir = dir.path().join("second");
        std::fs::create_dir_all(&first_dir).unwrap();
        std::fs::create_dir_all(&second_dir).unwrap();
        let first = write_schematic(&first_dir, "board.kicad_sch");
        let second = write_schematic(&second_dir, "board.kicad_sch");
        let out = dir.path().join("out");

        let one = served_export(&cli, &first, &out.join("First.svg")).await;
        let two = served_export(&cli, &second, &out.join("Second.svg")).await;

        assert_eq!(one["exported"], out.join("First.svg").display().to_string());
        assert_eq!(
            two["exported"],
            out.join("Second.svg").display().to_string()
        );
        let first_bytes = std::fs::read_to_string(out.join("First.svg")).unwrap();
        let second_bytes = std::fs::read_to_string(out.join("Second.svg")).unwrap();
        assert!(
            first_bytes.contains(&first.display().to_string()),
            "{first_bytes}"
        );
        assert!(
            second_bytes.contains(&second.display().to_string()),
            "{second_bytes}"
        );
    }

    /// The requested name may match the name kicad-cli gave a child sheet in
    /// staging (`<stem>-<sheetname>.svg`). The root must still land there with
    /// the root's content, and the child must keep its own content under the
    /// substituted name — renaming in place would clobber the child first.
    #[tokio::test]
    async fn a_requested_name_matching_a_child_staged_name_keeps_both_contents() {
        let dir = tempfile::tempdir().unwrap();
        let cli = svg_cli(dir.path(), true);
        let schematic = write_schematic(dir.path(), "single_pin_nets.kicad_sch");
        let out = dir.path().join("out");
        let output = out.join("single_pin_nets-Child.svg");

        let body = served_export(&cli, &schematic, &output).await;

        let child = out.join("single_pin_nets-Child-Child.svg");
        assert_eq!(body["exported"], output.display().to_string(), "{body}");
        assert_eq!(
            body["files"],
            json!([output.display().to_string(), child.display().to_string()]),
            "{body}"
        );
        assert!(
            std::fs::read_to_string(&output)
                .unwrap()
                .starts_with("ROOT ")
        );
        assert!(
            std::fs::read_to_string(&child)
                .unwrap()
                .starts_with("CHILD ")
        );
    }

    /// Callers migrating from the old directory-only semantics may pass an
    /// existing directory or a trailing-slash path. Both must be refused as
    /// errors without touching or replacing the directory.
    #[tokio::test]
    async fn a_directory_output_path_is_refused_without_touching_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let cli = svg_cli(dir.path(), false);
        let schematic = write_schematic(dir.path(), "leaf.kicad_sch");
        let existing_dir = dir.path().join("exports");
        std::fs::create_dir_all(&existing_dir).unwrap();
        let sentinel = existing_dir.join("keep.txt");
        std::fs::write(&sentinel, "do-not-delete").unwrap();

        let handler = crate::test_handler(ServerConfig {
            kicad_cli: cli.display().to_string(),
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");

        for bad_output in [
            existing_dir.display().to_string(),
            format!("{}/", dir.path().join("trailing").display()),
        ] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "export_schematic_svg",
                        "arguments": {
                            "schematic": schematic.display().to_string(),
                            "output": bad_output
                        }
                    }
                }))
                .await
                .expect("request returns a response");
            let result = response.result.expect("JSON-RPC result");
            assert_eq!(result["isError"], json!(true), "{result}");
            let text = result["content"][0]["text"].as_str().unwrap_or_default();
            assert!(
                text.contains("must name a file, not a directory"),
                "unexpected error text: {text}"
            );
        }

        assert!(existing_dir.is_dir(), "existing directory must survive");
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            "do-not-delete",
            "existing directory contents must survive"
        );
    }

    /// A derived child destination (`<output stem>-<sheetname>.svg`) may
    /// collide with an existing directory even when the requested root path is
    /// a valid file. Preflighting all mapped destinations before publishing
    /// any file must refuse the export while leaving both the child directory
    /// (with its contents) and the existing root SVG untouched.
    #[tokio::test]
    async fn a_child_directory_destination_is_refused_without_touching_root_or_child() {
        let dir = tempfile::tempdir().unwrap();
        let cli = svg_cli(dir.path(), true);
        let schematic = write_schematic(dir.path(), "single_pin_nets.kicad_sch");
        let out = dir.path().join("out");
        let output = out.join("Board.svg");
        let child_dir = out.join("Board-Child.svg");
        std::fs::create_dir_all(&child_dir).unwrap();
        std::fs::write(&output, "existing-root-svg").unwrap();
        let sentinel = child_dir.join("keep.txt");
        std::fs::write(&sentinel, "do-not-delete").unwrap();

        let handler = crate::test_handler(ServerConfig {
            kicad_cli: cli.display().to_string(),
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "export_schematic_svg",
                    "arguments": {
                        "schematic": schematic.display().to_string(),
                        "output": output.display().to_string()
                    }
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("JSON-RPC result");
        assert_eq!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(
            text.contains("must name a file, not a directory") && text.contains("Board-Child.svg"),
            "unexpected error text: {text}"
        );

        assert!(child_dir.is_dir(), "child directory must survive");
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            "do-not-delete",
            "child directory contents must survive"
        );
        assert_eq!(
            std::fs::read_to_string(&output).unwrap(),
            "existing-root-svg",
            "existing root SVG must not be replaced when a child destination is refused"
        );
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["Board-Child.svg", "Board.svg"]);
    }
}
