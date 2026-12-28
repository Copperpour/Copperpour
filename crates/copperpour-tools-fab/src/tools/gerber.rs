//! Read-only KiCad 11 Gerber/Excellon inspection, comparison, and rendering
//! tools: `get_gerber_info`, `compare_gerbers`, and `render_gerber_png`.
//!
//! These tools accept Gerber/Excellon file paths rather than `.kicad_pcb`
//! `board` arguments, so they keep `BoardAccess::None`. Temporary image outputs
//! live in a `tempfile::TempDir` dropped before the handler returns, keeping
//! all three tools strictly read-only.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::cli::gerber::{
    self as cli_gerber, GerberDiffOptions, GerberDiffPngOptions, GerberPngOptions, GerberUnits,
    GerberViewport,
};
use crate::tools::cli_refusal::CliInput;
use crate::tools::{ToolContext, ToolDef, get_path, invalid_arg};
use base64::Engine;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::Path;

use super::cli;

const TOOL_INFO: &str = "get_gerber_info";
const TOOL_COMPARE: &str = "compare_gerbers";
const TOOL_RENDER: &str = "render_gerber_png";

const MIN_DPI: u32 = 10;
const MAX_DPI: u32 = 1200;
const DEFAULT_DPI: u32 = 300;
const MIN_DIMENSION_PX: u32 = 1;
const MAX_DIMENSION_PX: u32 = 4096;
/// KiCad stores `--tolerance` in a signed C++ `int` (`2147483648` is rejected).
const MAX_TOLERANCE_NM: u64 = i32::MAX as u64;

#[cfg(test)]
mod tests;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![
        tool!(
            "get_gerber_info",
            "Inspect a Gerber or Excellon drill file using KiCad 11's `kicad-cli gerber info`. \
             Returns file type, item and aperture counts, bounding box, copper area, and \
             `is_empty` (`item_count == 0`). `bounding_box` is in KiCad's Y-down board frame \
             (the file's Y negated) with its origin at the top-left corner, and can be passed \
             to `render_gerber_png` as `viewport`. Always runs with `--strict` so malformed \
             inputs fail instead of returning empty metrics; KiCad does not detect a file cut \
             off before its end marker. Requires KiCad 11 or later; returns \
             `unsupported_capability` on KiCad 10.",
            json!({
                "type": "object",
                "properties": {
                    "file": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to a Gerber or Excellon drill file"
                    },
                    "units": {
                        "type": "string",
                        "enum": ["mm", "inch", "mils"],
                        "default": "mm",
                        "description": "Linear units for bounding box and area ('mm', 'inch', or 'mils')"
                    }
                },
                "required": ["file"],
                "additionalProperties": false
            }),
            |args, ctx| async move { handle_get_gerber_info(args, ctx).await }
        ),
        tool!(
            "compare_gerbers",
            "Compare two Gerber or Excellon drill files using KiCad 11's `kicad-cli gerber diff`. \
             Passes `--no-align` by default so bounding-box shifts and coordinate regressions are \
             caught when comparing two exports of the same board; set `align_bounding_boxes: true` \
             to align their bounding-box origins first. Computes `has_differences` and `identical` \
             from added and removed areas directly (KiCad 11 reports 0% / `within_threshold: true` \
             when the reference file has zero area). Optionally returns a diff PNG inline when \
             `include_diff_image` is true. Always runs with `--strict`. Requires KiCad 11 or later; \
             returns `unsupported_capability` on KiCad 10.",
            json!({
                "type": "object",
                "properties": {
                    "reference_file": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to the reference (baseline) Gerber or Excellon file"
                    },
                    "comparison_file": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to the comparison (new) Gerber or Excellon file"
                    },
                    "align_bounding_boxes": {
                        "type": "boolean",
                        "default": false,
                        "description": "Align both files by their bounding-box origins before comparing. Defaults to false (`--no-align`) to catch shifted layers"
                    },
                    "tolerance_nm": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 2147483647,
                        "default": 0,
                        "description": "Floating-point comparison tolerance in nanometres (0-2147483647)"
                    },
                    "include_diff_image": {
                        "type": "boolean",
                        "default": false,
                        "description": "Also render a diff PNG and attach it as an inline image content block"
                    },
                    "dpi": {
                        "type": "integer",
                        "minimum": 10,
                        "maximum": 1200,
                        "default": 300,
                        "description": "Resolution in DPI for the diff PNG when `include_diff_image` is true"
                    },
                    "antialias": {
                        "type": "boolean",
                        "default": true,
                        "description": "Enable anti-aliasing for the diff PNG"
                    },
                    "transparent": {
                        "type": "boolean",
                        "default": false,
                        "description": "Use a transparent background for the diff PNG"
                    }
                },
                "required": ["reference_file", "comparison_file"],
                "additionalProperties": false
            }),
            |args, ctx| async move { handle_compare_gerbers(args, ctx).await }
        ),
        tool!(
            "render_gerber_png",
            "Render a single Gerber or Excellon drill file to a PNG image using KiCad 11's \
             `kicad-cli gerber convert png` and return its actual pixel dimensions alongside the \
             inline base64 PNG content block. Supports DPI or explicit pixel width/height, \
             anti-aliasing, transparency, `#RRGGBB` colors, and an optional viewport crop. \
             Always runs with `--strict`. Valid empty files return `plan_blocked`; malformed \
             files return `malformed_file`. Requires KiCad 11 or later; returns \
             `unsupported_capability` on KiCad 10.",
            json!({
                "type": "object",
                "properties": {
                    "file": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to a Gerber or Excellon drill file"
                    },
                    "dpi": {
                        "type": "integer",
                        "minimum": 10,
                        "maximum": 1200,
                        "default": 300,
                        "description": "Resolution in DPI (overridden when `width_px` or `height_px` is given)"
                    },
                    "width_px": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 4096,
                        "description": "Optional output width in pixels (1-4096, overrides `dpi`)"
                    },
                    "height_px": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 4096,
                        "description": "Optional output height in pixels (1-4096, overrides `dpi`)"
                    },
                    "antialias": {
                        "type": "boolean",
                        "default": true,
                        "description": "Enable anti-aliasing"
                    },
                    "transparent": {
                        "type": "boolean",
                        "default": false,
                        "description": "Use a transparent background (cannot be combined with `background`)"
                    },
                    "foreground": {
                        "type": "string",
                        "pattern": "^#[0-9A-Fa-f]{6}$",
                        "description": "Foreground color as `#RRGGBB`"
                    },
                    "background": {
                        "type": "string",
                        "pattern": "^#[0-9A-Fa-f]{6}$",
                        "description": "Background color as `#RRGGBB` (incompatible with `transparent: true`)"
                    },
                    "viewport": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Optional viewport rectangle to render, in the same Y-down frame as `get_gerber_info`'s `bounding_box` (the file's Y negated). Set `units` to the units that box was requested in",
                        "properties": {
                            "units": {
                                "type": "string",
                                "enum": ["mm", "inch", "mils"],
                                "default": "mm",
                                "description": "Units for viewport coordinates and size"
                            },
                            "origin_x": { "type": "number", "description": "Left edge of the viewport" },
                            "origin_y": { "type": "number", "description": "Top edge of the viewport; Y increases downward" },
                            "width": { "type": "number", "exclusiveMinimum": 0, "description": "Viewport width (> 0)" },
                            "height": { "type": "number", "exclusiveMinimum": 0, "description": "Viewport height (> 0)" }
                        },
                        "required": ["origin_x", "origin_y", "width", "height"]
                    }
                },
                "required": ["file"],
                "additionalProperties": false
            }),
            |args, ctx| async move { handle_render_gerber_png(args, ctx).await }
        ),
    ]
}

// ─── Shared helpers ──────────────────────────────────────────────────────────

fn plan_blocked(operation: &str, message: impl Into<String>) -> CallToolResult {
    let message = message.into();
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons: vec![message.clone()],
        },
        message,
    )
}

async fn ensure_kicad_11(
    kicad_cli: &str,
    tool: &str,
) -> anyhow::Result<Result<String, CallToolResult>> {
    match cli::kicad_cli_version(kicad_cli).await {
        Ok(version) if cli::is_kicad_11_or_later(&version) => Ok(Ok(version)),
        Ok(version) => {
            let shown = if version.is_empty() {
                "unknown"
            } else {
                &version
            };
            Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::UnsupportedCapability {
                    capability: tool.into(),
                    kicad_version: (!version.is_empty()).then_some(version.clone()),
                },
                format!(
                    "{tool} needs KiCad 11 or later, and '{kicad_cli}' reports {shown}. \
                     Install KiCad 11 or set `kicad_cli` in the Copperpour configuration \
                     to a KiCad 11 kicad-cli."
                ),
            )))
        }
        Err(error)
            if error
                .downcast_ref::<cli::CliSpawnError>()
                .is_some_and(|spawn| spawn.source.kind() == ErrorKind::NotFound) =>
        {
            Ok(Err(plan_blocked(
                tool,
                format!(
                    "kicad-cli was not found (configured as '{kicad_cli}'). Install KiCad 11, \
                     or set `kicad_cli` in the Copperpour configuration to its kicad-cli, then retry."
                ),
            )))
        }
        Err(error) => Err(error),
    }
}

fn malformed_file(path: &Path, reason: impl Into<String>, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: copperpour_sexp::paths::display_path(path),
            reason: reason.into(),
        },
        message,
    )
}

fn malformed_cli_input(path: &Path, label: &str, error: &cli::CliExitError) -> CallToolResult {
    let reason = error.to_string();
    let message = malformed_input_message(path, label, &reason);
    malformed_file(path, reason, message)
}

fn malformed_input_message(path: &Path, label: &str, reason: &str) -> String {
    format!(
        "kicad-cli could not load {label} '{}' ({reason}). Inspect the file or re-export it \
         from KiCad, then retry.",
        path.display()
    )
}

/// Name the malformed input after `gerber diff` exits 3. KiCad 11 prints only
/// parser diagnostics there, never a file name, so each input is probed with
/// `gerber info --strict`.
async fn malformed_diff_input(
    kicad_cli: &str,
    reference: &Path,
    comparison: &Path,
    diff_error: anyhow::Error,
) -> anyhow::Result<CallToolResult> {
    let mut malformed = Vec::new();
    for (label, path) in [
        ("reference_file", reference),
        ("comparison_file", comparison),
    ] {
        let Err(probe_error) = cli_gerber::gerber_info(kicad_cli, path, GerberUnits::Mm).await
        else {
            continue;
        };
        match probe_error.downcast_ref::<cli::CliExitError>() {
            Some(exit) if exit.code == Some(cli::EXIT_INVALID_INPUT_FILE) => {
                malformed.push((label, path, exit.to_string()));
            }
            // A file already proven malformed is still the answer.
            _ if !malformed.is_empty() => {}
            _ => {
                return Err(anyhow::anyhow!(
                    "{diff_error}; follow-up gerber info probe of {label} '{}' also failed: \
                     {probe_error:#}",
                    path.display()
                ));
            }
        }
    }
    let Some((label, path, reason)) = malformed.first() else {
        return Err(anyhow::anyhow!(
            "{diff_error}; gerber info then loaded both '{}' and '{}', so the malformed input \
             could not be identified. Retry in case a file changed during the comparison.",
            reference.display(),
            comparison.display()
        ));
    };
    let mut message = malformed_input_message(path, label, reason);
    if let Some((other_label, other_path, _)) = malformed.get(1) {
        message.push_str(&format!(
            " {other_label} '{}' is malformed too.",
            other_path.display()
        ));
    }
    Ok(malformed_file(path, reason, message))
}

/// Parse actual PNG pixel dimensions from the IHDR header. Never echoes
/// caller-requested dimensions.
fn parse_png_dimensions(bytes: &[u8]) -> anyhow::Result<(u32, u32)> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    anyhow::ensure!(
        bytes.len() >= 24,
        "PNG output is truncated ({} bytes)",
        bytes.len()
    );
    anyhow::ensure!(
        &bytes[..8] == SIGNATURE,
        "output does not start with a valid PNG signature"
    );
    anyhow::ensure!(
        bytes[8..12] == 13u32.to_be_bytes(),
        "PNG IHDR chunk has invalid length"
    );
    anyhow::ensure!(
        &bytes[12..16] == b"IHDR",
        "PNG output is missing an IHDR header"
    );
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    anyhow::ensure!(
        width > 0 && height > 0,
        "PNG IHDR reported non-positive dimensions ({width}x{height})"
    );
    Ok((width, height))
}

fn parse_units(
    args: &Value,
    field: &str,
    default: GerberUnits,
) -> Result<GerberUnits, CallToolResult> {
    let Some(value) = args.get(field) else {
        return Ok(default);
    };
    if value.is_null() {
        return Ok(default);
    }
    match value.as_str() {
        Some("mm") => Ok(GerberUnits::Mm),
        Some("inch") => Ok(GerberUnits::Inch),
        Some("mils") => Ok(GerberUnits::Mils),
        Some(other) => Err(invalid_arg(
            field,
            format!("must be 'mm', 'inch', or 'mils', got '{other}'"),
        )),
        None => Err(invalid_arg(
            field,
            "must be a string ('mm', 'inch', or 'mils')",
        )),
    }
}

fn parse_bool(args: &Value, field: &str, default: bool) -> Result<bool, CallToolResult> {
    let Some(value) = args.get(field) else {
        return Ok(default);
    };
    if value.is_null() {
        return Ok(default);
    }
    value
        .as_bool()
        .ok_or_else(|| invalid_arg(field, "must be a boolean"))
}

fn parse_u64_strict(value: &Value, field: &str, max: u64) -> Result<u64, CallToolResult> {
    let invalid = || invalid_arg(field, format!("must be an integer between 0 and {max}"));
    let parsed = if let Some(n) = value.as_u64() {
        n
    } else if let Some(f) = value.as_f64() {
        // JSON Schema treats integral floats like `300.0` and `3e2` as integers.
        // Reject non-finite, negative, fractional, or out-of-range values without truncation.
        if !f.is_finite() || f < 0.0 || f.fract() != 0.0 || f > max as f64 {
            return Err(invalid());
        }
        f as u64
    } else {
        return Err(invalid());
    };
    if parsed > max {
        return Err(invalid());
    }
    Ok(parsed)
}

fn parse_bounded_u64(
    args: &Value,
    field: &str,
    default: u64,
    max: u64,
) -> Result<u64, CallToolResult> {
    let Some(value) = args.get(field) else {
        return Ok(default);
    };
    if value.is_null() {
        return Ok(default);
    }
    parse_u64_strict(value, field, max)
}

fn parse_bounded_u32(
    args: &Value,
    field: &str,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, CallToolResult> {
    match parse_opt_bounded_u32(args, field, min, max)? {
        Some(value) => Ok(value),
        None => Ok(default),
    }
}

fn parse_opt_bounded_u32(
    args: &Value,
    field: &str,
    min: u32,
    max: u32,
) -> Result<Option<u32>, CallToolResult> {
    let Some(value) = args.get(field) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let raw = parse_u64_strict(value, field, u64::from(max))?;
    let n = u32::try_from(raw)
        .map_err(|_| invalid_arg(field, format!("must be an integer between {min} and {max}")))?;
    if n < min || n > max {
        return Err(invalid_arg(
            field,
            format!("must be an integer between {min} and {max}, got {n}"),
        ));
    }
    Ok(Some(n))
}

fn validate_hex_color(field: &str, value: &str) -> Result<String, CallToolResult> {
    let valid = value.len() == 7
        && value.starts_with('#')
        && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit);
    if !valid {
        return Err(invalid_arg(
            field,
            format!("must be a 6-digit hex color like '#RRGGBB', got '{value}'"),
        ));
    }
    Ok(value.to_owned())
}

fn parse_opt_color(args: &Value, field: &str) -> Result<Option<String>, CallToolResult> {
    let Some(value) = args.get(field) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let text = value
        .as_str()
        .ok_or_else(|| invalid_arg(field, "must be a '#RRGGBB' color string"))?;
    validate_hex_color(field, text).map(Some)
}

fn parse_viewport(args: &Value) -> Result<Option<GerberViewport>, CallToolResult> {
    let Some(value) = args.get("viewport") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_object() {
        return Err(invalid_arg("viewport", "must be an object"));
    }
    let units = parse_units(value, "units", GerberUnits::Mm)?;
    let number = |key: &str| {
        let field = format!("viewport.{key}");
        value
            .get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .ok_or_else(|| invalid_arg(&field, "must be a finite number"))
    };
    let origin_x = number("origin_x")?;
    let origin_y = number("origin_y")?;
    let width = number("width")?;
    let height = number("height")?;
    if width <= 0.0 {
        return Err(invalid_arg("viewport.width", "must be greater than 0"));
    }
    if height <= 0.0 {
        return Err(invalid_arg("viewport.height", "must be greater than 0"));
    }
    // `gerber_convert_png_args` passes this sum to KiCad.
    if !(origin_y + height).is_finite() {
        return Err(invalid_arg(
            "viewport.origin_y",
            "plus `viewport.height` must be a finite number",
        ));
    }
    Ok(Some(GerberViewport {
        units,
        origin_x,
        origin_y,
        width,
        height,
    }))
}

fn validate_non_empty_file_arg(
    args: &Value,
    field: &str,
) -> Result<std::path::PathBuf, CallToolResult> {
    let path = get_path(args, field).map_err(|e| invalid_arg(field, e.to_string()))?;
    if path.as_os_str().is_empty() {
        return Err(invalid_arg(field, "must not be empty"));
    }
    Ok(path)
}

// ─── Handlers ────────────────────────────────────────────────────────────────

async fn handle_get_gerber_info(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let file = match validate_non_empty_file_arg(args, "file") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    let units = match parse_units(args, "units", GerberUnits::Mm) {
        Ok(units) => units,
        Err(refusal) => return Ok(refusal),
    };

    let input = CliInput {
        path: &file,
        field: "file",
        operation: TOOL_INFO,
    };
    if let Some(refusal) = input.open_refusal()? {
        return Ok(refusal);
    }

    let kicad_cli = &ctx.config.kicad_cli;
    let kicad_version = match ensure_kicad_11(kicad_cli, TOOL_INFO).await? {
        Ok(version) => version,
        Err(refusal) => return Ok(refusal),
    };

    let info = match cli_gerber::gerber_info(kicad_cli, &file, units).await {
        Ok(info) => info,
        Err(error) => {
            if let Some(exit) = error.downcast_ref::<cli::CliExitError>()
                && exit.code == Some(cli::EXIT_INVALID_INPUT_FILE)
            {
                return Ok(malformed_cli_input(&file, "file", exit));
            }
            return Err(error);
        }
    };

    let area_units = GerberUnits::area_units_from_cli(&info.units);
    Ok(CallToolResult::json(&json!({
        "file": copperpour_sexp::paths::display_path(&file),
        "filename": info.filename,
        "type": info.file_type,
        "units": info.units,
        "area_units": area_units,
        "item_count": info.item_count,
        "aperture_count": info.aperture_count,
        "is_empty": info.item_count == 0,
        "bounding_box": info.bounding_box,
        "copper_area": info.copper_area,
        "kicad_version": kicad_version,
    })))
}

async fn handle_compare_gerbers(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let reference = match validate_non_empty_file_arg(args, "reference_file") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    let comparison = match validate_non_empty_file_arg(args, "comparison_file") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    let align_bounding_boxes = match parse_bool(args, "align_bounding_boxes", false) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let tolerance_nm = match parse_bounded_u64(args, "tolerance_nm", 0, MAX_TOLERANCE_NM) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let include_diff_image = match parse_bool(args, "include_diff_image", false) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let dpi = match parse_bounded_u32(args, "dpi", DEFAULT_DPI, MIN_DPI, MAX_DPI) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let antialias = match parse_bool(args, "antialias", true) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let transparent = match parse_bool(args, "transparent", false) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    for (field, path) in [
        ("reference_file", &reference),
        ("comparison_file", &comparison),
    ] {
        let input = CliInput {
            path,
            field,
            operation: TOOL_COMPARE,
        };
        if let Some(refusal) = input.open_refusal()? {
            return Ok(refusal);
        }
    }

    let kicad_cli = &ctx.config.kicad_cli;
    let kicad_version = match ensure_kicad_11(kicad_cli, TOOL_COMPARE).await? {
        Ok(version) => version,
        Err(refusal) => return Ok(refusal),
    };

    let diff_options = GerberDiffOptions {
        align_bounding_boxes,
        tolerance_nm,
    };
    let diff = match cli_gerber::gerber_diff_json(kicad_cli, &reference, &comparison, &diff_options)
        .await
    {
        Ok(diff) => diff,
        Err(error) => {
            if let Some(exit) = error.downcast_ref::<cli::CliExitError>()
                && exit.code == Some(cli::EXIT_INVALID_INPUT_FILE)
            {
                return malformed_diff_input(kicad_cli, &reference, &comparison, error).await;
            }
            return Err(error);
        }
    };

    // Derive difference directly from area deltas: KiCad 11 reports
    // `total_diff_percent: 0.0` and `within_threshold: true` when the
    // reference file has zero area even if the comparison file has copper.
    let has_differences = diff.additions.area > 0.0 || diff.removals.area > 0.0;
    let identical = !has_differences;
    let area_units = GerberUnits::area_units_from_cli(&diff.units);

    let mut body = json!({
        "reference_file": copperpour_sexp::paths::display_path(&reference),
        "comparison_file": copperpour_sexp::paths::display_path(&comparison),
        "reference_filename": diff.reference_file,
        "comparison_filename": diff.comparison_file,
        "units": diff.units,
        "area_units": area_units,
        "align_bounding_boxes": align_bounding_boxes,
        "tolerance_nm": tolerance_nm,
        "identical": identical,
        "has_differences": has_differences,
        "reference_area": diff.reference.area,
        "comparison_area": diff.comparison.area,
        "overlap_area": diff.overlap.area,
        "additions": diff.additions,
        "removals": diff.removals,
        "net_change": diff.net_change,
        "total_diff_percent": diff.total_diff_percent,
        "max_diff_percent": diff.max_diff_percent,
        "within_threshold": diff.within_threshold,
        "kicad_version": kicad_version,
    });

    if !include_diff_image {
        return Ok(CallToolResult::json(&body));
    }

    let tempdir = tempfile::Builder::new()
        .prefix("copperpour-gerber-diff-")
        .tempdir()?;
    let output_path = tempdir.path().join("diff.png");
    let png_options = GerberDiffPngOptions {
        diff: diff_options,
        dpi,
        antialias,
        transparent,
    };
    let png_bytes = match cli_gerber::gerber_diff_png(
        kicad_cli,
        &reference,
        &comparison,
        &output_path,
        &png_options,
    )
    .await
    {
        Ok(bytes) => bytes,
        Err(error) => {
            // An input can change after the JSON pass loaded it.
            if let Some(exit) = error.downcast_ref::<cli::CliExitError>()
                && exit.code == Some(cli::EXIT_INVALID_INPUT_FILE)
            {
                return malformed_diff_input(kicad_cli, &reference, &comparison, error).await;
            }
            if let Some(exit) = error.downcast_ref::<cli::CliExitError>()
                && exit.code == Some(cli::EXIT_GERBER_RENDER_FAILED)
                && diff.reference.area == 0.0
                && diff.comparison.area == 0.0
                && exit
                    .diagnostics()
                    .to_ascii_lowercase()
                    .contains("failed to write png")
            {
                return Ok(plan_blocked(
                    TOOL_COMPARE,
                    "KiCad cannot render a diff PNG when neither file has any copper area; \
                     retry with `include_diff_image: false`.",
                ));
            }
            return Err(error);
        }
    };

    let (width_px, height_px) = parse_png_dimensions(&png_bytes)?;
    body["diff_image"] = json!({
        "width_px": width_px,
        "height_px": height_px,
        "png_bytes": png_bytes.len(),
        "dpi": dpi,
        "antialias": antialias,
        "transparent": transparent,
    });
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    let mut result = CallToolResult::json(&body);
    result
        .content
        .extend(CallToolResult::image(b64, "image/png").content);
    Ok(result)
}

async fn handle_render_gerber_png(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let file = match validate_non_empty_file_arg(args, "file") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    let dpi = match parse_bounded_u32(args, "dpi", DEFAULT_DPI, MIN_DPI, MAX_DPI) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let width_px = match parse_opt_bounded_u32(args, "width_px", MIN_DIMENSION_PX, MAX_DIMENSION_PX)
    {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let height_px =
        match parse_opt_bounded_u32(args, "height_px", MIN_DIMENSION_PX, MAX_DIMENSION_PX) {
            Ok(v) => v,
            Err(refusal) => return Ok(refusal),
        };
    let antialias = match parse_bool(args, "antialias", true) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let transparent = match parse_bool(args, "transparent", false) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let foreground = match parse_opt_color(args, "foreground") {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let background = match parse_opt_color(args, "background") {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    if transparent && background.is_some() {
        return Ok(invalid_arg(
            "background",
            "cannot be combined with `transparent: true`",
        ));
    }
    let viewport = match parse_viewport(args) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    let input = CliInput {
        path: &file,
        field: "file",
        operation: TOOL_RENDER,
    };
    if let Some(refusal) = input.open_refusal()? {
        return Ok(refusal);
    }

    let kicad_cli = &ctx.config.kicad_cli;
    let kicad_version = match ensure_kicad_11(kicad_cli, TOOL_RENDER).await? {
        Ok(version) => version,
        Err(refusal) => return Ok(refusal),
    };

    let tempdir = tempfile::Builder::new()
        .prefix("copperpour-gerber-render-")
        .tempdir()?;
    let output_path = tempdir.path().join("render.png");
    let options = GerberPngOptions {
        dpi,
        width_px,
        height_px,
        antialias,
        transparent,
        foreground: foreground.clone(),
        background: background.clone(),
        viewport,
    };

    let png_bytes = match cli_gerber::gerber_convert_png(kicad_cli, &file, &output_path, &options)
        .await
    {
        Ok(bytes) => bytes,
        Err(error) => {
            if let Some(exit) = error.downcast_ref::<cli::CliExitError>() {
                if exit.code == Some(cli::EXIT_INVALID_INPUT_FILE) {
                    return Ok(malformed_cli_input(&file, "file", exit));
                }
                if exit.code == Some(cli::EXIT_GERBER_RENDER_FAILED)
                    && exit
                        .diagnostics()
                        .to_ascii_lowercase()
                        .contains("no draw items")
                {
                    // On KiCad 11 `convert png` reports "no draw items" with exit 2
                    // for both valid empty layers and corrupt files. Disambiguate with
                    // `gerber info --strict` on this failure path only.
                    match cli_gerber::gerber_info(kicad_cli, &file, GerberUnits::Mm).await {
                        Ok(info) if info.item_count == 0 => {
                            return Ok(plan_blocked(
                                TOOL_RENDER,
                                format!(
                                    "'{}' is a valid file with 0 draw items, so KiCad cannot \
                                     render a PNG for it.",
                                    file.display()
                                ),
                            ));
                        }
                        Err(probe_err) => {
                            if let Some(probe_exit) = probe_err.downcast_ref::<cli::CliExitError>()
                                && probe_exit.code == Some(cli::EXIT_INVALID_INPUT_FILE)
                            {
                                return Ok(malformed_cli_input(&file, "file", probe_exit));
                            }
                            return Err(anyhow::anyhow!(
                                "{error}; follow-up gerber info probe also failed: {probe_err:#}"
                            ));
                        }
                        Ok(_) => {}
                    }
                }
            }
            return Err(error);
        }
    };

    let (actual_width, actual_height) = parse_png_dimensions(&png_bytes)?;
    let mut body = json!({
        "file": copperpour_sexp::paths::display_path(&file),
        "width_px": actual_width,
        "height_px": actual_height,
        "png_bytes": png_bytes.len(),
        "antialias": antialias,
        "transparent": transparent,
        "kicad_version": kicad_version,
    });
    if width_px.is_none() && height_px.is_none() {
        body["dpi"] = json!(dpi);
    }
    if let Some(w) = width_px {
        body["requested_width_px"] = json!(w);
    }
    if let Some(h) = height_px {
        body["requested_height_px"] = json!(h);
    }
    if let Some(fg) = foreground {
        body["foreground"] = json!(fg);
    }
    if let Some(bg) = background {
        body["background"] = json!(bg);
    }
    if let Some(vp) = viewport {
        body["viewport"] = json!({
            "units": vp.units.as_cli_arg(),
            "origin_x": vp.origin_x,
            "origin_y": vp.origin_y,
            "width": vp.width,
            "height": vp.height,
        });
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    let mut result = CallToolResult::json(&body);
    result
        .content
        .extend(CallToolResult::image(b64, "image/png").content);
    Ok(result)
}
