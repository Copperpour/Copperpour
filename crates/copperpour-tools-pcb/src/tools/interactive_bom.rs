//! `export_interactive_bom`: one HTML file that lists a board's parts line by
//! line beside drawings of its two sides, and lights the parts of a line.
//!
//! KiCad draws the board: `kicad-cli` plots the solder mask openings, the
//! silkscreen and the outline, and the page shows the plots as pictures. The
//! shapes that light up lie over them, in the same board millimetres.

use super::cli;
use super::pcb_export::{board_layers, footprint_has_attr};
use super::placement::footprint_value;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::cli_refusal::{CliInput, output_name_refusal, output_refusal};
use crate::tools::saved_hierarchy::natural_compare;
use crate::tools::{
    ToolContext, ToolDef, extension_is, get_path, invalid_arg, malformed_file_refusal, opt_str_list,
};
use anyhow::Context;
use base64::{Engine, engine::general_purpose::STANDARD};
use copperpour_sexp::board::{
    CourtyardSource, board_edges_bbox, footprint_courtyard, footprint_placement,
    footprint_reference_str, footprints,
};
use copperpour_sexp::geometry::transform_pad;
use copperpour_sexp::layers::{Layer, plot_suffix, shown_names, table_canonical_names};
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use copperpour_tool_api::hex::sha256_hex;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use usvg::roxmltree;

#[cfg(test)]
mod page_tests;
#[cfg(all(test, unix))]
mod tests;

const OPERATION: &str = "export_interactive_bom";
const SCRIPT: &str = include_str!("interactive_bom/page.js");
const STYLE: &str = include_str!("interactive_bom/page.css");

/// The first board format with Do Not Populate in a footprint's `attr`
/// (`pcb_io_kicad_sexpr.h`), from KiCad 8's development. KiCad 7 saved it as a
/// property `dnp`, which can stay on a board of a later one but means nothing there.
const DNP_IN_ATTR: f64 = 20230410.0;

/// Each side's plots, bottom first.
const PLOTS: [[&str; 3]; 2] = [
    ["F.Mask", "F.SilkS", "Edge.Cuts"],
    ["B.Mask", "B.SilkS", "Edge.Cuts"],
];

type Point = (f64, f64);

pub(super) fn tool() -> ToolDef {
    tool!(
        "export_interactive_bom",
        "Export the saved .kicad_pcb on disk (unsaved KiCad editor changes are excluded) as an \
         interactive bill of materials: one HTML file for soldering and debugging, with the parts \
         grouped into lines beside drawings of both board sides, which kicad-cli plots. Choosing \
         a line, a reference or a part lights it in both. The file works offline and loads \
         nothing. Parts excluded from the BOM are left out; DNP parts have lines of their own.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "output": { "type": "string", "description": "Output file path (.html or .htm); an existing file is replaced" },
                "fields": {
                    "type": "array",
                    "description": "Footprint fields to show as columns, such as MPN. Parts that differ in one are on different lines. A field that no listed part has refuses the call.",
                    "items": { "type": "string" }
                }
            },
            "required": ["board", "output"]
        }),
        |args, ctx| async move { handle_export_interactive_bom(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::CliSaved)
}

struct Part {
    reference: String,
    back: bool,
    /// Outlines in board millimetres; none when the footprint's geometry cannot be read.
    outlines: Vec<Vec<Point>>,
    frame: Frame,
    /// Centre and radius of each pad that the other side shows too.
    through: Vec<(Point, f64)>,
}

/// The box around a part's outlines, upright at the part's own rotation.
#[derive(Default)]
struct Frame {
    centre: Point,
    size: Point,
    rotation_deg: f64,
}

/// Parts with one value, footprint and set of fields.
struct Line {
    value: String,
    footprint: String,
    fields: Vec<String>,
    dnp: bool,
    parts: Vec<Part>,
}

/// The part of the board's plane that the drawings show.
struct View {
    min: Point,
    size: Point,
}

struct Page<'a> {
    title: &'a str,
    board_sha256: &'a str,
    source: &'a [(&'a str, String)],
    notes: &'a [String],
    fields: &'a [String],
    lines: &'a [Line],
    view: &'a View,
    plots: &'a BTreeMap<String, String>,
}

async fn handle_export_interactive_bom(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = get_path(args, "output")?;
    let fields = match opt_str_list(args, "fields") {
        Ok(fields) => fields.unwrap_or_default(),
        Err(refusal) => return Ok(refusal),
    };
    if let Some(refusal) = output_name_refusal(&output, "HTML") {
        return Ok(refusal);
    }
    if !extension_is(&output, "html") && !extension_is(&output, "htm") {
        return Ok(invalid_arg("output", "must end in .html or .htm"));
    }
    let input = CliInput {
        path: &board,
        field: "board",
        operation: OPERATION,
    };
    if let Some(refusal) = input.open_refusal()? {
        return Ok(refusal);
    }
    let bytes = tokio::fs::read(&board)
        .await
        .with_context(|| format!("cannot read board {}", board.display()))?;
    let unreadable = |reason| Ok(malformed_file_refusal(&board, "Cannot read board", reason));
    let tree = match std::str::from_utf8(&bytes).map(parse_sexp) {
        Ok(Ok(tree)) => tree,
        Ok(Err(error)) => return unreadable(error.to_string()),
        Err(error) => return unreadable(error.to_string()),
    };
    let layers = match board_layers(&tree) {
        Ok(table) => plotted_layers(&table),
        Err(error) => return unreadable(format!("{error:#}")),
    };
    let title_block = match copperpour_sexp::title_block::read(&tree) {
        Ok(block) => block,
        Err(error) => return unreadable(error.to_string()),
    };
    // KiCad reads the project's text variables and custom rules, which can set
    // the mask openings, from beside the board.
    let mut beside = Vec::new();
    for extension in ["kicad_pro", "kicad_dru"] {
        let path = board.with_extension(extension);
        if path.try_exists()? {
            if let Some(refusal) = (CliInput {
                path: &path,
                ..input
            })
            .open_refusal()?
            {
                return Ok(refusal);
            }
            beside.push(path);
        }
    }

    let (excluded, listed): (Vec<&SexpNode>, Vec<&SexpNode>) = footprints(&tree)
        .into_iter()
        .partition(|fp| footprint_has_attr(fp, "exclude_from_bom"));
    let mut excluded: Vec<String> = excluded.into_iter().map(reference).collect();
    excluded.sort_by(|a, b| natural_compare(a, b));
    if listed.is_empty() {
        let reason = if tree.find("module").is_some() {
            "is in the format of KiCad 5 or older; save it in KiCad 10 first".to_owned()
        } else {
            let excluded = excluded.len();
            format!("has no part to list; {excluded} are excluded from the BOM")
        };
        return Ok(invalid_arg("board", reason));
    }
    if let Some(refusal) = unknown_field_refusal(&fields, &listed) {
        return Ok(refusal);
    }
    let dnp_in_attr = tree.find_f64("version") >= Some(DNP_IN_ATTR);
    let (lines, differing) = lines(&listed, &fields, dnp_in_attr);

    let staging = match cli::staging_for(&output, "HTML") {
        Ok(staging) => staging,
        Err(error) => return output_refusal(&error, "html").ok_or(error),
    };
    let cli = &ctx.config.kicad_cli;
    let view = view(&tree, &lines);
    let plotted = async {
        let copy = copy_board(staging.path(), &board, &bytes, &beside).await?;
        let plots = plot(cli, &copy, &layers, &view).await?;
        anyhow::Ok((plots, cli::kicad_cli_version(cli).await?))
    };
    let (plots, kicad) = match plotted.await {
        Ok(plotted) => plotted,
        // `None` is a failure that stays reportable.
        Err(error) => {
            return output_refusal(&error, "html")
                .or_else(|| input.cli_refusal(error.as_ref(), cli))
                .ok_or(error);
        }
    };

    let parts = || lines.iter().flat_map(|line| &line.parts);
    let not_drawn: Vec<&str> = parts()
        .filter(|part| part.outlines.is_empty())
        .map(|part| part.reference.as_str())
        .collect();
    let wanted = BTreeSet::from_iter(PLOTS.concat());
    let layers_not_drawn: Vec<&str> = wanted
        .into_iter()
        .filter(|layer| !layers.contains_key(*layer))
        .collect();
    let variants: Vec<&str> = tree
        .find("variants")
        .map(|variants| variants.find_all("variant"))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|variant| variant.find_str("name"))
        .collect();
    let notes: Vec<String> = [
        ("Left out, as excluded from the BOM", excluded.join(", ")),
        ("Not on the drawings", not_drawn.join(", ")),
        (
            "Layers the board does not have",
            layers_not_drawn.join(", "),
        ),
        (
            "Fields in which parts on one line differ",
            differing.join(", "),
        ),
        (
            "This is the base design, not a variant",
            variants.join(", "),
        ),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(note, names)| format!("{note}: {names}"))
    .collect();

    let name = board.file_name().unwrap_or_default().to_string_lossy();
    let board_sha256 = sha256_hex(&bytes);
    let source = [
        ("Board file", name.clone().into_owned()),
        ("SHA-256", board_sha256.clone()),
        ("Revision", title_block.revision),
        ("Date", title_block.date),
        ("KiCad", kicad.clone()),
        ("Copperpour", env!("CARGO_PKG_VERSION").to_owned()),
    ];
    let page = Page {
        title: match title_block.title.trim() {
            "" => &name,
            title => title,
        },
        board_sha256: &board_sha256,
        source: &source,
        notes: &notes,
        fields: &fields,
        lines: &lines,
        view: &view,
        plots: &plots,
    };
    if let Err(error) = cli::publish_verified_bytes(&output, page.html().as_bytes(), "HTML").await {
        return output_refusal(&error, "html").ok_or(error);
    }

    let dnp_count: usize = (lines.iter().filter(|line| line.dnp))
        .map(|line| line.parts.len())
        .sum();
    let mut body = json!({
        "success": true,
        "output": output.to_str().unwrap_or(""),
        "line_count": lines.len(),
        "part_count": parts().count(),
        "dnp_count": dnp_count,
        "excluded_from_bom": excluded,
        "not_drawn": not_drawn,
        "layers_not_drawn": layers_not_drawn,
        "differing_fields": differing,
        "variants_not_shown": variants,
        "board_sha256": board_sha256,
        "kicad_version": kicad,
    });
    super::board_source::provenance(
        &mut body,
        json!({
            "board": super::board_source::FROM_SAVED_BOARD,
            "drawings": super::board_source::FROM_KICAD_CLI,
            "html": super::board_source::FROM_DERIVED,
        }),
        super::board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&body))
}

// ─── The parts ───────────────────────────────────────────────────────────────

/// Properties that KiCad reads as something other than a field
/// (`PCB_IO_KICAD_SEXPR_PARSER::parseFOOTPRINT_unchecked`).
const NOT_FIELDS: [&str; 9] = [
    "Footprint",
    "Sheet file",
    "Sheet name",
    "Sheetfile",
    "Sheetname",
    "ki_description",
    "ki_fp_filters",
    "ki_keywords",
    "ki_locked",
];

fn field_names<'a>(parts: &[&'a SexpNode]) -> BTreeSet<&'a str> {
    let properties = parts.iter().flat_map(|fp| fp.find_all("property"));
    properties
        .filter_map(|property| property.get(1)?.as_str())
        .filter(|name| !NOT_FIELDS.contains(name))
        .collect()
}

fn unknown_field_refusal(fields: &[String], listed: &[&SexpNode]) -> Option<CallToolResult> {
    let known = field_names(listed);
    let index = fields.iter().position(|f| !known.contains(f.as_str()))?;
    let known = known.into_iter().collect::<Vec<_>>().join(", ");
    Some(invalid_arg(
        &format!("fields[{index}]"),
        format!(
            "no listed part has a field '{}'; they have {known}",
            fields[index]
        ),
    ))
}

/// The parts grouped into lines, and the fields in which parts on one line
/// differ. Lines and the parts in them are in the natural order of their
/// references, lines not to be populated last.
fn lines<'a>(
    listed: &[&'a SexpNode],
    fields: &[String],
    dnp_in_attr: bool,
) -> (Vec<Line>, Vec<&'a str>) {
    let mut groups: BTreeMap<(bool, &str, &str, Vec<&str>), Vec<&'a SexpNode>> = BTreeMap::new();
    for fp in listed {
        let key = (
            match dnp_in_attr {
                true => footprint_has_attr(fp, "dnp"),
                false => fp.property_value("dnp").is_some(),
            },
            footprint_value(fp).unwrap_or_default(),
            fp.get(1).and_then(SexpNode::as_str).unwrap_or_default(),
            fields.iter().map(|field| property(fp, field)).collect(),
        );
        groups.entry(key).or_default().push(fp);
    }
    let mut differing = BTreeSet::new();
    for group in groups.values() {
        differing.extend(field_names(group).into_iter().filter(|name| {
            let first = property(group[0], name);
            *name != "Reference" && group.iter().any(|fp| property(fp, name) != first)
        }));
    }
    let mut lines: Vec<Line> = groups
        .into_iter()
        .map(|((dnp, value, footprint, fields), group)| {
            let mut parts: Vec<Part> = group.into_iter().map(part).collect();
            parts.sort_by(|a, b| natural_compare(&a.reference, &b.reference));
            Line {
                value: value.to_owned(),
                footprint: footprint.to_owned(),
                fields: fields.into_iter().map(str::to_owned).collect(),
                dnp,
                parts,
            }
        })
        .collect();
    lines.sort_by(|a, b| {
        let first = |line: &Line| line.parts[0].reference.clone();
        (a.dnp.cmp(&b.dnp)).then_with(|| natural_compare(&first(a), &first(b)))
    });
    (lines, differing.into_iter().collect())
}

fn property<'a>(fp: &'a SexpNode, name: &str) -> &'a str {
    fp.property_value(name).unwrap_or_default()
}

fn reference(fp: &SexpNode) -> String {
    let reference = footprint_reference_str(fp).filter(|reference| !reference.is_empty());
    reference.unwrap_or("(no reference)").to_owned()
}

fn part(fp: &SexpNode) -> Part {
    let (outlines, frame) = footprint_courtyard(fp).map_or_else(Default::default, |courtyard| {
        let ((x, y), rotation_deg) = (courtyard.at, courtyard.rotation_deg);
        let on_board = |(lx, ly)| transform_pad(lx, ly, x, y, rotation_deg);
        let (x1, y1, x2, y2) = match courtyard.bbox_source {
            // A point would not show.
            CourtyardSource::AnchorOnly => (-0.5, -0.5, 0.5, 0.5),
            _ => courtyard.local_bbox,
        };
        let frame = Frame {
            centre: on_board(((x1 + x2) / 2.0, (y1 + y2) / 2.0)),
            size: (x2 - x1, y2 - y1),
            rotation_deg,
        };
        let corners = [(x1, y1), (x2, y1), (x2, y2), (x1, y2)];
        let outlines = match courtyard.polygons {
            none if none.is_empty() => vec![corners.map(on_board).to_vec()],
            polygons => polygons,
        };
        (outlines, frame)
    });
    let back = fp.find_str("layer").is_some_and(|l| l.starts_with("B."));
    let through = footprint_placement(fp).map_or_else(
        |_| Vec::new(),
        |(x, y, rotation)| {
            fp.find_all("pad")
                .into_iter()
                .filter(|pad| is_through(pad, if back { "F.Cu" } else { "B.Cu" }))
                .filter_map(|pad| {
                    let (lx, ly) = pad.find("at")?.finite_pair()?;
                    let (w, h) = pad.find("size")?.finite_pair()?;
                    Some((transform_pad(lx, ly, x, y, rotation), w.max(h) / 2.0))
                })
                .collect()
        },
    );
    Part {
        reference: reference(fp),
        back,
        outlines,
        frame,
        through,
    }
}

/// Whether a pad is soldered on the side that has the copper layer `other` too:
/// a plated hole, or a pad there, as an edge connector has.
fn is_through(pad: &SexpNode, other: &str) -> bool {
    let layers = pad.find("layers").and_then(SexpNode::children);
    let there = |layer: &SexpNode| {
        let name = layer.as_str().unwrap_or_default();
        name == other || matches!(name, "*.Cu" | "F&B.Cu")
    };
    match pad.get(2).and_then(SexpNode::as_str) {
        Some("thru_hole") => true,
        Some("np_thru_hole") => false,
        _ => layers.is_some_and(|layers| layers.iter().any(there)),
    }
}

/// The box around `points`, by two of its corners.
fn bounds(points: impl Iterator<Item = Point>) -> Option<(Point, Point)> {
    points
        .map(|point| (point, point))
        .reduce(|(min, max), (point, _)| {
            (
                (min.0.min(point.0), min.1.min(point.1)),
                (max.0.max(point.0), max.1.max(point.1)),
            )
        })
}

impl Frame {
    fn area(&self) -> f64 {
        self.size.0 * self.size.1
    }

    /// The angle of a text along the longer side, never upside down, where the
    /// page mirrors the `back`.
    fn text_angle(&self, back: bool) -> f64 {
        let along = match self.size.0 >= self.size.1 {
            true => -self.rotation_deg,
            false => -self.rotation_deg - 90.0,
        };
        let angle = if back { -along } else { along };
        (angle + 90.0).rem_euclid(180.0) - 90.0
    }
}

/// The board's outline and every part, with a margin of 2 mm.
fn view(tree: &SexpNode, lines: &[Line]) -> View {
    let parts = lines.iter().flat_map(|line| &line.parts);
    let outline = board_edges_bbox(tree).map(|(x1, y1, x2, y2)| [(x1, y1), (x2, y2)]);
    let points = parts
        .flat_map(|part| part.outlines.iter().flatten().copied())
        .chain(outline.into_iter().flatten());
    let (min, max) = bounds(points).unwrap_or_default();
    View {
        min: (min.0 - 2.0, min.1 - 2.0),
        size: (max.0 - min.0 + 4.0, max.1 - min.1 + 4.0),
    }
}

// ─── KiCad's plots ───────────────────────────────────────────────────────────

/// A copy in `staging` of the board's `bytes` and the files `beside` it:
/// `kicad-cli` writes a `.kicad_prl` next to the board it opens.
async fn copy_board(
    staging: &Path,
    board: &Path,
    bytes: &[u8],
    beside: &[PathBuf],
) -> anyhow::Result<PathBuf> {
    let copy = staging.join(board.file_name().context("the board path names no file")?);
    tokio::fs::write(&copy, bytes).await?;
    for path in beside {
        let extension = path.extension().unwrap_or_default();
        tokio::fs::copy(path, copy.with_extension(extension)).await?;
    }
    Ok(copy)
}

/// The layers of [`PLOTS`] that the board has, each with the name it shows,
/// which KiCad names the plot's file after. Every board has an outline layer.
fn plotted_layers(table: &[Layer]) -> BTreeMap<String, String> {
    let on_board = table_canonical_names(table);
    shown_names(table)
        .into_iter()
        .filter(|(name, _)| PLOTS.concat().contains(&name.as_str()))
        .filter(|(name, _)| name == "Edge.Cuts" || on_board.contains(name))
        .collect()
}

/// KiCad's plot of each of the `layers`, cut to `view`.
async fn plot(
    cli: &str,
    board: &Path,
    layers: &BTreeMap<String, String>,
    view: &View,
) -> anyhow::Result<BTreeMap<String, String>> {
    let names: Vec<&str> = layers.keys().map(String::as_str).collect();
    let plots = board.with_file_name("plots");
    cli::export_svg_layers(cli, board, &plots, &names).await?;

    let stem = board.file_stem().unwrap_or_default().to_string_lossy();
    let mut cut = BTreeMap::new();
    for (layer, shown) in layers {
        let file = plots.join(format!("{stem}-{}.svg", plot_suffix(shown)));
        let svg = tokio::fs::read_to_string(&file)
            .await
            .with_context(|| format!("kicad-cli did not plot {layer}"))?;
        let svg = cut_to(&svg, view).with_context(|| format!("KiCad's plot of {layer}"))?;
        cut.insert(layer.clone(), svg);
    }
    Ok(cut)
}

/// The drawing in one of KiCad's plots, seen through `view`. The title goes: it
/// holds the time of the plot, which would make every export a new file.
fn cut_to(svg: &str, view: &View) -> anyhow::Result<String> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = roxmltree::Document::parse_with_options(svg, options)?;
    let root = document.root_element();
    let attribute = |name| root.attribute(name).unwrap_or_default();
    let width = attribute("width").strip_suffix("mm");
    anyhow::ensure!(
        width.is_some() && attribute("viewBox").split(' ').nth(2) == width,
        "is not drawn in millimetres"
    );
    let drawing = root
        .children()
        .find(|node| node.has_tag_name((SVG, "g")))
        .context("is empty")?;
    Ok(format!(
        r#"<svg xmlns="{SVG}" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" viewBox="{}">{}"#,
        view.attribute(),
        &svg[drawing.range().start..root.range().end]
    ))
}

const SVG: &str = "http://www.w3.org/2000/svg";

impl View {
    fn attribute(&self) -> String {
        let ((x, y), (w, h)) = (self.min, self.size);
        format!("{x:.3} {y:.3} {w:.3} {h:.3}")
    }
}

// ─── The page ────────────────────────────────────────────────────────────────

/// Board text made safe in HTML, in an element or a quoted attribute.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

impl Page<'_> {
    /// Beside [`escape`], the page's policy lets it load nothing from outside and
    /// run only [`SCRIPT`].
    fn html(&self) -> String {
        // A browser hashes them with the line ends of its parser.
        let script = SCRIPT.replace("\r\n", "\n");
        let style = format!(
            "{}.stage {{ max-width: calc(80vh * {:.4} * var(--zoom, 1)); }}\n",
            STYLE.replace("\r\n", "\n"),
            self.view.size.0 / self.view.size.1
        );
        let hash = |text: &str| STANDARD.encode(Sha256::digest(text));
        let mut html = format!(
            r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'sha256-{}'; script-src 'sha256-{}'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} – bill of materials</title>
<style>{style}</style>
</head>
<body data-board="{}">
<header>
<h1>{title}</h1>
<input type="search" id="filter" placeholder="Filter" aria-label="Filter the lines" autocomplete="off">
<label>Zoom <input type="range" id="zoom" min="1" max="8" step="0.5" value="1" autocomplete="off"></label>
<noscript>This browser runs no scripts here, so nothing lights up and no tick is kept.</noscript>
</header>
<main>
<section id="lines">
<table>
<thead><tr><th>Placed</th><th>Qty</th><th>References</th><th>Value</th><th>Footprint</th>"#,
            hash(&style),
            hash(&script),
            self.board_sha256,
            title = escape(self.title),
        );
        for field in self.fields {
            let _ = write!(html, "<th>{}</th>", escape(field));
        }
        html += "</tr></thead>\n<tbody>\n";
        let mut part_id = 0;
        for (id, line) in self.lines.iter().enumerate() {
            table_row(&mut html, id, line, &mut part_id);
        }
        html += "</tbody>\n</table>\n";
        for note in self.notes {
            let _ = writeln!(html, "<p>{}</p>", escape(note));
        }
        html += "<dl>\n";
        for (name, value) in self.source.iter().filter(|(_, value)| !value.is_empty()) {
            let _ = writeln!(html, "<dt>{name}</dt><dd>{}</dd>", escape(value));
        }
        html += "</dl>\n</section>\n<section id=\"sides\">\n";
        self.side(&mut html, false);
        self.side(&mut html, true);
        let _ = write!(
            html,
            "</section>\n</main>\n<script>{script}</script>\n</body>\n</html>\n"
        );
        html
    }

    /// One side's drawing. The back is drawn as seen from the front, like every
    /// KiCad plot, and the page's style mirrors it.
    fn side(&self, html: &mut String, back: bool) {
        let (name, class) = match back {
            true => ("Back", "stage back"),
            false => ("Front", "stage"),
        };
        let _ = write!(
            html,
            "<figure><figcaption>{name}</figcaption><div class=\"{class}\">"
        );
        for layer in PLOTS[usize::from(back)] {
            let Some(plot) = self.plots.get(layer) else {
                continue;
            };
            let class = layer.split_once('.').unwrap_or_default().1;
            let plot = STANDARD.encode(plot);
            let _ = write!(
                html,
                "<img alt=\"\" class=\"{class}\" src=\"data:image/svg+xml;base64,{plot}\">"
            );
        }
        let _ = writeln!(html, "<svg viewBox=\"{}\">", self.view.attribute());
        let (width, height) = self.view.size;
        let text_size = (width.max(height) / 45.0).max(0.8);
        let parts = (self.lines.iter().enumerate())
            .flat_map(|(id, line)| line.parts.iter().map(move |part| (id, line, part)));
        let mut parts: Vec<_> = parts.enumerate().collect();
        // The last one drawn is on top and takes the click: a small part rather
        // than the large one around it, and a fitted one rather than a DNP one.
        parts.sort_by(|(_, (_, a_line, a)), (_, (_, b_line, b))| {
            (b_line.dnp.cmp(&a_line.dnp)).then_with(|| b.frame.area().total_cmp(&a.frame.area()))
        });
        for (part_id, (id, line, part)) in parts {
            let shapes = match part.back == back {
                true => part.own_side(text_size),
                false => part.other_side(),
            };
            if shapes.is_empty() {
                continue;
            }
            let (class, dnp) = match line.dnp {
                true => (" class=\"dnp\"", " DNP"),
                false => ("", ""),
            };
            let _ = writeln!(
                html,
                "<g data-line=\"{id}\" data-part=\"{part_id}\"{class}><title>{} {}{dnp}</title>{shapes}</g>",
                escape(&part.reference),
                escape(&line.value),
            );
        }
        html.push_str("</svg></div></figure>\n");
    }
}

impl Part {
    /// The outlines and the reference, which shows when the part is lit.
    fn own_side(&self, text_size: f64) -> String {
        let mut shapes = String::new();
        for outline in &self.outlines {
            let points: Vec<String> = outline
                .iter()
                .map(|(x, y)| format!("{x:.3},{y:.3}"))
                .collect();
            let _ = write!(shapes, "<polygon points=\"{}\"/>", points.join(" "));
        }
        if !self.outlines.is_empty() {
            let Frame {
                centre: (x, y),
                size: (width, height),
                ..
            } = self.frame;
            let mirror = if self.back { -1 } else { 1 };
            let angle = self.frame.text_angle(self.back);
            // Inside the part's own box, so that no label lies on its neighbour.
            let letters = self.reference.chars().count().max(1) as f64;
            let size = text_size
                .min(0.8 * width.min(height))
                .min(width.max(height) / (0.7 * letters));
            let _ = write!(
                shapes,
                "<text transform=\"translate({x:.3} {y:.3}) scale({mirror} 1) rotate({angle:.1})\" font-size=\"{size:.3}\">{}</text>",
                escape(&self.reference)
            );
        }
        shapes
    }

    fn other_side(&self) -> String {
        let circles = self
            .through
            .iter()
            .map(|((x, y), r)| format!("<circle cx=\"{x:.3}\" cy=\"{y:.3}\" r=\"{r:.3}\"/>"));
        circles.collect()
    }
}

fn table_row(html: &mut String, id: usize, line: &Line, part_id: &mut usize) {
    let (class, dnp) = match line.dnp {
        true => (" class=\"dnp\"", " <strong>DNP</strong>"),
        false => ("", ""),
    };
    let references: Vec<&str> = line.parts.iter().map(|part| &*part.reference).collect();
    let _ = write!(
        html,
        "<tr data-line=\"{id}\"{class}><td><input type=\"checkbox\" aria-label=\"Placed: {}\"></td><td><button type=\"button\">{}</button></td><td>",
        escape(&references.join(" ")),
        line.parts.len()
    );
    for part in &line.parts {
        let back = if part.back {
            " <small>back</small>"
        } else {
            ""
        };
        let _ = write!(
            html,
            "<button type=\"button\" data-part=\"{part_id}\">{}{back}</button> ",
            escape(&part.reference)
        );
        *part_id += 1;
    }
    let footprint = line.footprint.rsplit(':').next().unwrap_or_default();
    let _ = write!(
        html,
        "</td><td>{}{dnp}</td><td title=\"{}\">{}</td>",
        escape(&line.value),
        escape(&line.footprint),
        escape(footprint)
    );
    for field in &line.fields {
        let _ = write!(html, "<td>{}</td>", escape(field));
    }
    html.push_str("</tr>\n");
}
