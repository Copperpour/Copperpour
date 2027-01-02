//! Layers of a saved board, plotted by `kicad-cli` and rasterized to a PNG.

use super::pcb_components::optional_kiid;
use super::pcb_export::{
    ResolvedLayers, back_view_layers, front_view_layers, layers_of_board, optional_string_array,
    read_saved_board, unreadable_board,
};
use super::pcb_item_query::parse_region;
use super::{board_source, cli};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::cli_refusal::{CliInput, output_refusal};
use crate::tools::visual_baseline::{MAX_VISUAL_WIDTH, visual_plan_blocked};
use crate::tools::{
    BoardAccess, ToolContext, ToolDef, get_path, invalid_arg, opt_bool, opt_string, opt_u32,
};
use copperpour_render::{
    BOARD_MARGIN_MM, BoardPicture, Frame, Region, RegionRefusal, svg_board_to_png,
};
use copperpour_sexp::{SexpNode, board, board::Side, bounds::footprint_bounds, parse_sexp};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[cfg(test)]
#[path = "board_render_tests.rs"]
pub(super) mod tests;

/// The canvas of KiCad's built-in theme, `LAYER_PCB_BACKGROUND` in
/// `builtin_color_themes.h`. Its layer colours are chosen for it, and a plot
/// carries no ground of its own: the silkscreen is hard to read on white.
pub(super) const CANVAS: [u8; 3] = [0, 16, 35];
const PAPER: [u8; 3] = [255, 255, 255];

pub(super) fn tool() -> ToolDef {
    tool!(
        "render_board_png",
        "Render layers of the saved .kicad_pcb file on disk (unsaved KiCad editor changes are \
         excluded) to PNG in KiCad's built-in colours: a kicad-cli plot rasterized in-process. \
         Returns the PNG path, its pixel dimensions, the region drawn in board mm and \
         provenance; with 'inline' true also the image as an image content block. Draws the \
         whole board, one 'region' or the surroundings of one 'reference'. 'side' back shows \
         the board from the back, left and right exchanged. A region grows to hold whole any \
         stroke-font text at least half inside it.",
        json!({
            "type": "object",
            "properties": {
                "board":  { "type": "string", "description": "Path to .kicad_pcb file" },
                "output": { "type": "string", "description": "Output PNG path (default: <board name>-pcb.png alongside the board)" },
                "layers": {
                    "type": "array",
                    "description": "Exact layer names, drawn in this order, the last on top. Omit or pass an empty array for the copper, mask and silkscreen of 'side' and Edge.Cuts. A name KiCad does not know or a layer the board does not have refuses the call.",
                    "items": { "type": "string" }
                },
                "side": { "type": "string", "enum": ["front", "back"], "description": "The side the board is seen from (default: the side the footprint is on, else front)" },
                "region": {
                    "type": "object",
                    "description": "The rectangle to draw, in board mm, at least 1 mm each way (default: the whole board)",
                    "properties": {
                        "x_min": { "type": "number" },
                        "y_min": { "type": "number" },
                        "x_max": { "type": "number" },
                        "y_max": { "type": "number" }
                    },
                    "required": ["x_min", "y_min", "x_max", "y_max"]
                },
                "reference": { "type": "string", "description": "Draw this footprint and 2 mm around it, instead of 'region'" },
                "kiid": { "type": "string", "description": "Exact footprint KIID (UUID) to choose among duplicate references" },
                "width_px":  { "type": "integer", "description": "Output width in pixels", "default": 1600, "minimum": 1, "maximum": MAX_VISUAL_WIDTH },
                "inline":    { "type": "boolean", "description": "Also return the PNG as an image content block", "default": false },
                "monochrome": { "type": "boolean", "description": "Render in black on white", "default": false }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_render_board_png(args, ctx).await }
    )
    .with_board_access(BoardAccess::CliSaved)
}

/// The part of the board a call asks for.
pub(super) enum Part {
    Whole,
    Region(Region),
    Footprint {
        reference: String,
        kiid: Option<String>,
    },
}

struct Request {
    board: PathBuf,
    output: PathBuf,
    layers: Vec<String>,
    side: Option<Side>,
    part: Part,
    width_px: u32,
    inline: bool,
    monochrome: bool,
}

/// A saved board, and what of it a call draws.
pub(super) struct View {
    pub(super) source: String,
    pub(super) side: Side,
    pub(super) layers: ResolvedLayers,
    pub(super) outline: Option<Region>,
    region: Option<Region>,
}

async fn handle_render_board_png(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let request = match parse_request(args, board) {
        Ok(request) => request,
        Err(refusal) => return Ok(refusal),
    };
    let input = CliInput {
        path: &request.board,
        field: "board",
        operation: "render_board_png",
    };
    let view = match view_of_board(&input, request.side, request.layers, &request.part).await? {
        Ok(view) => view,
        Err(refusal) => return Ok(refusal),
    };
    if let Err(error) = cli::check_output(&request.output, "PCB PNG") {
        return output_refusal(&error, "png").ok_or(error);
    }
    let svg = match plot(&input, &view, request.monochrome, &ctx.config.kicad_cli).await? {
        Ok(svg) => svg,
        Err(refusal) => return Ok(refusal),
    };
    let picture = BoardPicture {
        outline: view.outline,
        frame: view.region.map_or(Frame::Board, Frame::Part),
        mirrored: view.side == Side::Back,
        ground: if request.monochrome { PAPER } else { CANVAS },
    };
    let rendered = match svg_board_to_png(&svg, request.width_px, &picture) {
        Ok(rendered) => rendered,
        Err(error) => return Ok(render_refusal(&request.part, &error, "render_board_png")),
    };
    if let Err(error) = cli::publish_verified_bytes(&request.output, &rendered.png, "PCB PNG").await
    {
        return output_refusal(&error, "png").ok_or(error);
    }

    let mut body = json!({
        "rendered": request.output.display().to_string(),
        "width_px": rendered.width_px,
        "height_px": rendered.height_px,
        "png_bytes": rendered.png.len(),
        "side": side_name(view.side),
        "layers": view.layers.names,
        "monochrome": request.monochrome,
        "region": rendered.region.map(region_mm)
    });
    board_source::provenance(
        &mut body,
        json!({
            "board": board_source::FROM_SAVED_BOARD,
            "layers": view.layers.source,
            "render": board_source::FROM_KICAD_CLI,
        }),
        board_source::saved_snapshot_evidence(ctx, &request.board),
    );
    Ok(json_with_png(
        &body,
        request.inline.then_some(&rendered.png[..]),
    ))
}

/// The JSON report, followed by `png` as an image content block when given.
pub(super) fn json_with_png(body: &Value, png: Option<&[u8]>) -> CallToolResult {
    let mut result = CallToolResult::json(body);
    if let Some(png) = png {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        result
            .content
            .extend(CallToolResult::image(data, "image/png").content);
    }
    result
}

fn parse_request(args: &Value, board: PathBuf) -> Result<Request, CallToolResult> {
    let output = match opt_string(args, "output")? {
        Some(output) => PathBuf::from(output),
        // `<board name>.png` is where render_schematic_png puts the sheet.
        None => {
            let stem = board.file_stem().unwrap_or_default().to_string_lossy();
            board.with_file_name(format!("{stem}-pcb.png"))
        }
    };
    if let Some(refusal) = crate::tools::cli_refusal::output_name_refusal(&output, "PNG") {
        return Err(refusal);
    }
    // The picture replaces what is there, which must not be the design.
    let extension = output.extension().unwrap_or_default().to_ascii_lowercase();
    if extension.to_string_lossy().starts_with("kicad_") {
        let reason = "names a KiCad file, which the picture would replace";
        return Err(invalid_arg("output", reason));
    }
    let kiid = optional_kiid(args)?;
    let part = match (args["region"].is_null(), opt_string(args, "reference")?) {
        (true, Some(reference)) if reference.is_empty() && kiid.is_none() => {
            return Err(invalid_arg(
                "reference",
                "is empty; pass 'kiid' to name a footprint that has no reference",
            ));
        }
        (true, Some(reference)) => Part::Footprint { reference, kiid },
        (_, None) if kiid.is_some() => {
            return Err(invalid_arg("kiid", "needs the 'reference' it is one of"));
        }
        (true, None) => Part::Whole,
        (false, None) => Part::Region(region_arg(args)?),
        (false, Some(_)) => {
            return Err(invalid_arg("region", "cannot be given with 'reference'"));
        }
    };
    Ok(Request {
        output,
        layers: optional_string_array(args, "layers")?,
        side: side_arg(args)?,
        part,
        width_px: width_arg(args)?,
        inline: opt_bool(args, "inline")?,
        monochrome: opt_bool(args, "monochrome")?,
        board,
    })
}

pub(super) fn side_arg(args: &Value) -> Result<Option<Side>, CallToolResult> {
    match opt_string(args, "side")?.as_deref() {
        None => Ok(None),
        Some("front") => Ok(Some(Side::Front)),
        Some("back") => Ok(Some(Side::Back)),
        Some(_) => Err(invalid_arg("side", "must be front or back")),
    }
}

pub(super) fn width_arg(args: &Value) -> Result<u32, CallToolResult> {
    let width_px = opt_u32(args, "width_px")?.unwrap_or(1600);
    if !(1..=MAX_VISUAL_WIDTH).contains(&width_px.into()) {
        let reason = format!("must be between 1 and {MAX_VISUAL_WIDTH}");
        return Err(invalid_arg("width_px", reason));
    }
    Ok(width_px)
}

pub(super) fn side_name(side: Side) -> &'static str {
    match side {
        Side::Front => "front",
        Side::Back => "back",
    }
}

/// `region` for a response, to 0.1 um.
pub(super) fn region_mm(region: Region) -> Value {
    let mm = |value: f64| (value * 1e4).round() / 1e4;
    json!({
        "x_min": mm(region.x_min), "y_min": mm(region.y_min),
        "x_max": mm(region.x_max), "y_max": mm(region.y_max)
    })
}

fn region_arg(args: &Value) -> Result<Region, CallToolResult> {
    let nm = parse_region(args)?;
    // A region near zero size would come out as a blank image.
    if nm.x_max - nm.x_min < 1_000_000 || nm.y_max - nm.y_min < 1_000_000 {
        return Err(invalid_arg(
            "region",
            "x_max must be at least 1 mm more than x_min, and y_max than y_min",
        ));
    }
    let [x_min, y_min, x_max, y_max] =
        [nm.x_min, nm.y_min, nm.x_max, nm.y_max].map(|nm| nm as f64 / 1e6);
    Ok(Region {
        x_min,
        y_min,
        x_max,
        y_max,
    })
}

/// The `layers` and `part` of the saved board, from `side` or the one `part` is on.
pub(super) async fn view_of_board(
    input: &CliInput<'_>,
    side: Option<Side>,
    layers: Vec<String>,
    part: &Part,
) -> anyhow::Result<Result<View, CallToolResult>> {
    let source = match read_saved_board(input).await? {
        Ok(source) => source,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let (mounted, outline, region) = match geometry_of(input.path, &source, part) {
        Ok(geometry) => geometry,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let side = side.unwrap_or(mounted);
    let preset = match side {
        Side::Front => front_view_layers,
        Side::Back => back_view_layers,
    };
    let layers = layers_of_board(layers, input.path, &source, Some(preset));
    Ok(layers.map(|layers| View {
        source,
        side,
        layers,
        outline,
        region,
    }))
}

/// The view as an SVG in board mm, if the board stayed as it was read.
pub(super) async fn plot(
    input: &CliInput<'_>,
    view: &View,
    monochrome: bool,
    kicad_cli: &str,
) -> anyhow::Result<Result<Vec<u8>, CallToolResult>> {
    let layers: Vec<&str> = view.layers.names.iter().map(String::as_str).collect();
    let svg = match cli::render_pcb_svg(kicad_cli, input.path, &layers, monochrome).await {
        Ok(svg) => svg,
        Err(error) => {
            let refusal = input.cli_refusal(error.as_ref(), kicad_cli);
            return refusal.map(Err).ok_or(error);
        }
    };
    if !matches!(read_saved_board(input).await?, Ok(now) if now == view.source) {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![input.path.display().to_string()],
            },
            "The board changed while KiCad plotted it, so nothing was rendered. Call again.",
        )));
    }
    Ok(Ok(svg))
}

/// The side `part` is mounted on, the board's outline and the region `part` is.
fn geometry_of(
    board: &Path,
    source: &str,
    part: &Part,
) -> Result<(Side, Option<Region>, Option<Region>), CallToolResult> {
    let unreadable = |reason| unreadable_board(board, reason);
    let tree = parse_sexp(source).map_err(|error| unreadable(error.to_string()))?;
    if tree.head() != Some("kicad_pcb") {
        return Err(unreadable("not a (kicad_pcb ...) file".into()));
    }
    let mut mounted = Side::Front;
    let region = match part {
        Part::Whole => None,
        Part::Region(region) => Some(*region),
        Part::Footprint { reference, kiid } => {
            let footprint = footprint_of(&tree, reference, kiid.as_deref())?;
            if footprint.find_str("layer") == Some("B.Cu") {
                mounted = Side::Back;
            }
            let bounds = footprint_bounds(&tree, footprint)
                .ok_or_else(|| unreadable("a footprint's geometry cannot be read".into()))?;
            Some(region_of(bounds).grown(BOARD_MARGIN_MM))
        }
    };
    let outline = board::board_edges_bbox(&tree).map(region_of);
    Ok((mounted, outline, region))
}

fn region_of((x_min, y_min, x_max, y_max): copperpour_sexp::bounds::Bbox) -> Region {
    Region {
        x_min,
        y_min,
        x_max,
        y_max,
    }
}

/// The footprint `reference` names, or the one of them with `kiid`, chosen and
/// refused as the tools that edit a footprint do.
fn footprint_of<'a>(
    tree: &'a SexpNode,
    reference: &str,
    kiid: Option<&str>,
) -> Result<&'a SexpNode, CallToolResult> {
    // KiCad reads a footprint's `tstamp`, in older files, as its KIID too.
    let kiid_of = |footprint: &SexpNode| {
        let kiid = footprint.find_str("uuid").or(footprint.find_str("tstamp"));
        kiid.unwrap_or_default().to_owned()
    };
    let reference_of =
        |footprint: &'a SexpNode| board::footprint_reference_str(footprint).unwrap_or_default();
    let named: Vec<&SexpNode> = board::footprints(tree)
        .into_iter()
        .filter(|footprint| match kiid {
            Some(kiid) => kiid_of(footprint) == kiid,
            None => reference_of(footprint) == reference,
        })
        .collect();
    let stale = |target: &str, reason: String| {
        let kind = ToolErrorKind::StaleTarget {
            target: target.to_owned(),
            reason: reason.clone(),
        };
        CallToolResult::error_kind(kind, reason)
    };
    match (&named[..], kiid) {
        ([footprint], _) if reference_of(footprint) == reference => Ok(footprint),
        ([footprint], kiid) => {
            let kiid = kiid.unwrap_or_default();
            let observed = reference_of(footprint);
            let reason =
                format!("Footprint KIID '{kiid}' has reference '{observed}', not '{reference}'");
            Err(stale(kiid, reason))
        }
        ([], Some(kiid)) => Err(stale(
            kiid,
            format!("No footprint on this board has KIID '{kiid}'"),
        )),
        (_, Some(kiid)) => Err(invalid_arg(
            "kiid",
            format!("more than one footprint has KIID '{kiid}'; draw a 'region' instead"),
        )),
        ([], None) => Err(invalid_arg(
            "reference",
            format!("no footprint '{reference}' on this board"),
        )),
        _ => {
            let mut kiids: Vec<String> = named.iter().map(|footprint| kiid_of(footprint)).collect();
            kiids.sort();
            kiids.dedup();
            if kiids.len() < named.len() || kiids[0].is_empty() {
                return Err(invalid_arg(
                    "reference",
                    format!(
                        "'{reference}' names more than one footprint, and their KIIDs do not \
                         tell them apart; draw a 'region' instead"
                    ),
                ));
            }
            let places: Vec<String> = named
                .iter()
                .map(|footprint| {
                    let (x, y, _) = board::footprint_placement(footprint).unwrap_or_default();
                    format!("{} at ({x}, {y}) mm", kiid_of(footprint))
                })
                .collect();
            Err(CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: reference.to_owned(),
                    candidates: kiids,
                },
                format!(
                    "'{reference}' names more than one footprint; pass 'kiid' to choose one: {}",
                    places.join(", ")
                ),
            ))
        }
    }
}

pub(super) fn render_refusal(
    part: &Part,
    error: &anyhow::Error,
    operation: &str,
) -> CallToolResult {
    let field = match (error.downcast_ref::<RegionRefusal>(), part) {
        (Some(RegionRefusal::TooTall { .. }), _) => "width_px",
        (Some(RegionRefusal::Empty), _) => "layers",
        (Some(_), Part::Footprint { .. }) => "reference",
        (Some(_), _) => "region",
        (None, _) => {
            return visual_plan_blocked(
                operation,
                format!("kicad-cli plotted the board but its SVG does not render: {error:#}"),
            );
        }
    };
    invalid_arg(field, error.to_string())
}
