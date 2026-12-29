//! `compare_kicad_files`: what changed between two saved KiCad files, as KiCad
//! 11's `kicad-cli … diff` finds it.
//!
//! KiCad's JSON holds every change but gives lengths as bare internal units.
//! Its text has the units but loses a value that the system's locale cannot
//! write, such as `10kΩ` in the C locale. So the changes come from the JSON and
//! only the measurements from the text.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::cli::{self, api_server::version_before_kicad_11};
use crate::tools::cli_refusal::CliInput;
use crate::tools::{
    BoundedList, ToolContext, ToolDef, get_path, invalid_arg, opt_bool, response_limit,
};
use anyhow::Context as _;
use base64::Engine as _;
use copperpour_sexp::paths::display_path;
use copperpour_tools_schematic::tools::load_schematic_tree_or_refusal;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(test)]
mod tests;

const TOOL: &str = "compare_kicad_files";

/// What `pcb diff` leaves out (11.0.0-rc1, `pcbDiffPropertyIsNoise` and
/// `IsTeardropArea` in `pcb_differ.cpp`).
const BOARD_NOT_COMPARED: &str = "KiCad's board comparison leaves out some changes, so no differences does not prove \
     the boards equal. It omits a track, via, pad, or zone that only moved to another \
     net, a changed pad shape, a moved or resized item inside a footprint, and an added \
     or removed teardrop.";

const IMAGE_SIDE_PX: u32 = 1600;

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "compare_kicad_files",
        "Compare two saved versions of a KiCad file and list added, removed, and \
         modified items using KiCad 11's diff (requires KiCad 11 or later). Accepts two \
         boards (.kicad_pcb), schematics (.kicad_sch), symbol libraries (.kicad_sym), or \
         footprint library folders (.pretty); for a single .kicad_mod, pass its .pretty \
         folder. Schematics are compared across the whole hierarchy from the given root, \
         so each version needs its child sheet files beside it; a change on a reused \
         sheet is listed once per use. Returns counts across all changes and the first \
         `limit` items with old and new property values for modified items. For boards, `not_compared` \
         notes what KiCad omits (including net-only moves), and `include_image` returns \
         a PNG of the changes. Reads saved files only; unsaved editor changes are not \
         seen.",
        json!({
            "type": "object",
            "properties": {
                "before": { "type": "string", "description": "Path to the older file or .pretty folder" },
                "after": { "type": "string", "description": "Path to the newer one, of the same type" },
                "limit": { "type": "integer", "minimum": 0, "default": 50,
                    "description": "Most changes to list; the counts cover all" },
                "include_image": { "type": "boolean", "default": false,
                    "description": "Boards only: also return a PNG with added items green, removed red and modified amber" }
            },
            "required": ["before", "after"]
        }),
        |args, ctx| async move { handle_compare_kicad_files(args, ctx).await }
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Board,
    Schematic,
    SymbolLibrary,
    FootprintLibrary,
}

impl Kind {
    fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "kicad_pcb" => Some(Self::Board),
            "kicad_sch" => Some(Self::Schematic),
            "kicad_sym" => Some(Self::SymbolLibrary),
            "pretty" => Some(Self::FootprintLibrary),
            _ => None,
        }
    }

    /// Its name in the response and its kicad-cli command.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Board => ("board", "pcb"),
            Self::Schematic => ("schematic", "sch"),
            Self::SymbolLibrary => ("symbol_library", "sym"),
            Self::FootprintLibrary => ("footprint_library", "fp"),
        }
    }

    fn units_per_mm(self) -> f64 {
        match self {
            Self::Board | Self::FootprintLibrary => 1e6,
            Self::Schematic | Self::SymbolLibrary => 1e4,
        }
    }
}

async fn handle_compare_kicad_files(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let before = get_path(args, "before")?;
    let after = get_path(args, "after")?;
    let limit = match response_limit(args, 50) {
        Ok(limit) => limit,
        Err(refusal) => return Ok(refusal),
    };
    let include_image = match opt_bool(args, "include_image") {
        Ok(flag) => flag,
        Err(refusal) => return Ok(refusal),
    };
    let kind = match checked_kind(&before, &after)? {
        Ok(kind) => kind,
        Err(refusal) => return Ok(refusal),
    };
    if include_image && kind != Kind::Board {
        return Ok(invalid_arg("include_image", "is available for boards only"));
    }
    let kicad_cli = &ctx.config.kicad_cli;
    if let Some(refusal) = kicad_11_refusal(kicad_cli).await? {
        return Ok(refusal);
    }
    let mut files = Vec::new();
    for root in [&before, &after] {
        match compared_files(kind, root)? {
            Ok(paths) => files.extend(paths),
            Err(refusal) => return Ok(refusal),
        }
    }
    let files: Vec<_> = files
        .into_iter()
        .map(|path| (revision(&path), path))
        .collect();

    let (document, command) = kind.names();
    let scratch = tempfile::tempdir().context("create a directory for KiCad's report")?;
    let run = async |format: &str| {
        let output = scratch.path().join(format!("diff.{format}"));
        let differ = cli::diff(kicad_cli, command, &before, &after, format, &output).await?;
        let written = std::fs::read(&output).context("read KiCad's report")?;
        anyhow::Ok((differ, String::from_utf8_lossy(&written).into_owned()))
    };
    // A later run reads the files again, and must find what the first one did.
    let run_again = async |format: &str| {
        let result = run(format).await;
        let changed = files.iter().filter(|(was, path)| *was != revision(path));
        let paths: Vec<_> = changed.map(|(_, path)| display_path(path)).collect();
        if paths.is_empty() {
            return anyhow::Ok(Ok(result?.1));
        }
        let message = format!(
            "{} changed while KiCad compared the files. Compare them again.",
            paths.join(", ")
        );
        Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::Conflict { paths },
            message,
        )))
    };
    let (differ, report) = match run("json").await {
        Ok(report) => report,
        Err(error) => return load_refusal(error, &before, &after),
    };
    let report: Value = serde_json::from_str(&report).context("parse KiCad's report")?;
    let changes = report["changes"]
        .as_array()
        .context("KiCad's report has no changes list")?;
    anyhow::ensure!(
        differ != changes.is_empty(),
        "kicad-cli's exit code and its report disagree on whether the files differ"
    );

    let mut counts = BTreeMap::from([("added", 0), ("removed", 0), ("modified", 0)]);
    let mut by_type: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for change in changes {
        let how = text(change, "kind");
        *counts.entry(how).or_default() += 1;
        *by_type
            .entry(text(change, "typeName"))
            .or_default()
            .entry(how)
            .or_default() += 1;
    }
    let listed = BoundedList::new(changes, limit);
    let measured = if listed.items.iter().any(|c| text(c, "kind") == "modified") {
        match run_again("text").await? {
            Ok(text) => text,
            Err(refusal) => return Ok(refusal),
        }
    } else {
        String::new()
    };
    let mut lines = measured.lines();
    let items: Vec<Value> = listed
        .items
        .iter()
        .map(|change| {
            let mut item = describe(change, &mut lines, 1);
            let side = |index: usize| {
                change["bbox"][index].as_f64().unwrap_or_default() / kind.units_per_mm()
            };
            item["box_mm"] =
                json!({ "x": side(0), "y": side(1), "width": side(2), "height": side(3) });
            item
        })
        .collect();

    let mut answer = json!({
        "source": "saved_files",
        "document": document,
        "before": display_path(&before),
        "after": display_path(&after),
        "differences_found": differ,
        "counts": counts,
        "counts_by_type": by_type,
        "changes": items,
        "changes_shown": listed.shown,
        "changes_truncated": listed.truncated,
    });
    if kind == Kind::Board {
        answer["not_compared"] = json!(BOARD_NOT_COMPARED);
    }
    if !include_image {
        return Ok(CallToolResult::json(&answer));
    }
    // KiCad's own PNG is drawn at a fixed scale: it cuts off a board wider
    // than about 87 mm and shrinks a smaller one into a corner (11.0.0-rc1,
    // `computeViewport` in `diff_renderer_plotter.cpp`).
    let svg = match run_again("svg").await? {
        Ok(svg) => svg,
        Err(refusal) => return Ok(refusal),
    };
    let image = copperpour_render::svg_drawing_to_png(svg.as_bytes(), IMAGE_SIDE_PX)?;
    let mut result = CallToolResult::json(&answer);
    let data = base64::engine::general_purpose::STANDARD.encode(&image.png);
    result
        .content
        .extend(CallToolResult::image(data, "image/png").content);
    Ok(result)
}

fn text<'a>(change: &'a Value, key: &str) -> &'a str {
    change[key].as_str().unwrap_or_default()
}

/// One change for the response. `lines` is KiCad's text report from this change
/// on, in the JSON's order, and `depth` how far its line is indented.
fn describe(change: &Value, lines: &mut std::str::Lines, depth: usize) -> Value {
    let (how, type_name) = (text(change, "kind"), text(change, "typeName"));
    let indent = "  ".repeat(depth);
    let header = format!("{indent}{how} {type_name} {}", text(change, "id"));
    lines.find(|line| line.starts_with(&header));

    let mut item = json!({ "change": how, "type": type_name, "id": change["id"] });
    if let Some(name) = change["refdes"].as_str() {
        item["name"] = json!(name);
    }
    if how != "modified" {
        // Its properties are all it had, or has.
        return item;
    }
    let properties: Vec<Value> = change["properties"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|property| {
            let name = text(property, "name");
            let start = format!("{indent}  {name}: ");
            // An item can have two properties of one name. The C locale can
            // blank a name, so a line that is not found moves nothing.
            let mut ahead = lines.clone();
            let shown = ahead
                .by_ref()
                .take_while(|line| !starts_change(line))
                .find_map(|line| line.strip_prefix(&start)?.split_once(" -> "));
            if shown.is_some() {
                *lines = ahead;
            }
            json!({
                "name": name,
                "before": value(&property["before"], shown.map(|(before, _)| before)),
                "after": value(&property["after"], shown.map(|(_, after)| after)),
            })
        })
        .collect();
    item["properties"] = json!(properties);
    let children: Vec<Value> = change["children"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|child| describe(child, lines, depth + 1))
        .collect();
    if !children.is_empty() {
        item["items"] = json!(children);
    }
    item
}

fn starts_change(line: &str) -> bool {
    [
        "added ",
        "removed ",
        "modified ",
        "collision ",
        "duplicate_uuid ",
    ]
    .iter()
    .any(|how| line.trim_start().starts_with(how))
}

/// A property's value: as the JSON has it, or for a measurement as KiCad
/// `shown` it, with its unit.
fn value(value: &Value, shown: Option<&str>) -> Value {
    let raw = &value["v"];
    match (text(value, "type"), shown) {
        ("none", _) => Value::Null,
        ("bool" | "string" | "kiid", _) => raw.clone(),
        ("enum", _) => match text(value, "label") {
            "" => raw.clone(),
            label => json!(label),
        },
        // The C locale cannot write the degree sign, and the text loses the
        // whole value.
        ("double", Some("")) => json!(format!("{raw}°")),
        (_, Some(shown)) if !shown.is_empty() => json!(shown),
        _ => json!(format!("{raw} (KiCad's internal value)")),
    }
}

/// The type both paths have, once both are there.
fn checked_kind(before: &Path, after: &Path) -> std::io::Result<Result<Kind, CallToolResult>> {
    let mut kinds = Vec::new();
    for (field, path) in [("before", before), ("after", after)] {
        let shown = display_path(path);
        let Some(kind) = Kind::of(path) else {
            return Ok(Err(invalid_arg(
                field,
                format!(
                    "'{shown}' must be a .kicad_pcb, .kicad_sch or .kicad_sym file or a .pretty \
                     folder. For a single .kicad_mod, pass the .pretty folder that holds it"
                ),
            )));
        };
        let file = CliInput {
            path,
            field,
            operation: TOOL,
        };
        if kind != Kind::FootprintLibrary || !path.exists() {
            if let Some(refusal) = file.open_refusal()? {
                return Ok(Err(refusal));
            }
        } else if !path.is_dir() {
            return Ok(Err(invalid_arg(
                field,
                format!("'{shown}' must be a folder"),
            )));
        }
        kinds.push(kind);
    }
    if kinds[0] != kinds[1] {
        return Ok(Err(invalid_arg(
            "after",
            format!(
                "is a {} and `before` a {}; both must be of one type",
                kinds[1].names().0,
                kinds[0].names().0
            ),
        )));
    }
    Ok(Ok(kinds[0]))
}

async fn kicad_11_refusal(kicad_cli: &str) -> anyhow::Result<Option<CallToolResult>> {
    match version_before_kicad_11(kicad_cli).await {
        Ok(None) => Ok(None),
        Ok(Some(version)) => Ok(Some(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: TOOL.into(),
                kicad_version: Some(version.clone()),
            },
            format!(
                "{TOOL} needs KiCad 11 or later, and '{kicad_cli}' is {version}. Set kicad_cli \
                 in the Copperpour configuration to a KiCad 11 kicad-cli."
            ),
        ))),
        Err(error)
            if error
                .downcast_ref::<cli::CliSpawnError>()
                .is_some_and(|spawn| spawn.source.kind() == ErrorKind::NotFound) =>
        {
            let reason = format!(
                "kicad-cli was not found (configured as '{kicad_cli}'). Install KiCad 11, or set \
                 kicad_cli in the Copperpour configuration to its kicad-cli, then retry."
            );
            Ok(Some(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: TOOL.into(),
                    reasons: vec![reason.clone()],
                },
                reason,
            )))
        }
        Err(error) => Err(error),
    }
}

/// The files that KiCad reads for `root`. A folder counts too, as its own
/// revision shows a file that was added to it or removed.
fn compared_files(kind: Kind, root: &Path) -> anyhow::Result<Result<Vec<PathBuf>, CallToolResult>> {
    let mut files = vec![root.to_path_buf()];
    match kind {
        Kind::Schematic => return sheet_files(root),
        Kind::FootprintLibrary => {
            for entry in std::fs::read_dir(root)? {
                files.push(entry?.path());
            }
        }
        Kind::Board | Kind::SymbolLibrary => {}
    }
    Ok(Ok(files))
}

fn revision(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// All sheet files of a schematic. Refuses one that is missing or does not
/// parse. KiCad says nothing about it: it reports all that is on the sheet as
/// added or removed (11.0.0-rc1).
fn sheet_files(root: &Path) -> anyhow::Result<Result<Vec<PathBuf>, CallToolResult>> {
    let mut seen = HashSet::new();
    let mut waiting: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(path) = waiting.pop() {
        // A sheet can lead back to itself, by a longer path each time.
        if !seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone())) {
            continue;
        }
        let tree = match load_schematic_tree_or_refusal(&path)? {
            Ok((_, tree)) => tree,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let folder = path.parent().unwrap_or(Path::new(""));
        for sheet in tree.find_all("sheet") {
            // KiCad 6 wrote "Sheet file".
            let file = ["Sheetfile", "Sheet file"]
                .iter()
                .find_map(|name| sheet.property_value(name));
            waiting.extend(file.map(|file| folder.join(file)));
        }
    }
    Ok(Ok(seen.into_iter().collect()))
}

/// The refusal for a file that KiCad could not load, or `error` itself.
fn load_refusal(
    error: anyhow::Error,
    before: &Path,
    after: &Path,
) -> anyhow::Result<CallToolResult> {
    let reason = match error.downcast_ref::<cli::CliExitError>() {
        Some(exit) if exit.code == Some(cli::EXIT_INVALID_INPUT_FILE) => exit.to_string(),
        _ => return Err(error),
    };
    // KiCad's message names the file. One path can start with the other.
    let path = [before, after]
        .into_iter()
        .filter(|path| reason.contains(&format!("Failed to load {}", path.to_string_lossy())))
        .max_by_key(|path| path.as_os_str().len())
        .map_or_else(
            || format!("{} or {}", display_path(before), display_path(after)),
            display_path,
        );
    let message =
        format!("KiCad could not load {path} ({reason}). Open it in KiCad to see why, then retry.");
    Ok(CallToolResult::error_kind(
        ToolErrorKind::MalformedFile { path, reason },
        message,
    ))
}
