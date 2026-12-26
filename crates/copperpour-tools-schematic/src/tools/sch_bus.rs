//! `sch_bus` toolset — buses, bus entries, and pin-to-bus fan-out.
//!
//! A KiCad bus is three things drawn together, and all three have to agree or
//! the bus carries nothing:
//!
//!   1. the **bus segment** itself — geometrically a wire, distinguished only
//!      by the node name and by the label attached to it;
//!   2. a **bus entry** per member — the 45° tick that bridges the gap between
//!      a wire and the bus. It is not decoration: without it the wire and the
//!      bus do not touch, because they are deliberately drawn apart;
//!   3. a **label on every wire stub**, naming the member signal, plus a label
//!      on the bus naming the group.
//!
//! Membership is by *name*, never by geometry: a stub joins the bus because its
//! label matches a member of the bus label, so `connect_pins_to_bus` writes all
//! three parts from one call rather than leaving the caller to line them up.
//!
//! Bus label syntax, both accepted by `add_schematic_net_label`:
//!   - vector  `X_DIG[1..6]`   — members `X_DIG1` … `X_DIG6`
//!   - group   `{A B C}`       — members named individually

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    PlacedPins, ToolContext, ToolDef, get_path, invalid_arg, opt_f64, opt_str, require_f64,
};
use copperpour_sexp::schematic::{
    BusEntryDirection, format_bus, format_bus_entry, format_net_label, format_wire,
};
use serde_json::json;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![
        tool!(
            "add_bus",
            "Add a bus segment between two points. Geometrically a wire, but KiCad treats it as a \
             bus: it carries the members named by the bus label attached to it (vector \
             'NAME[1..6]' or group '{A B C}'), and ordinary wires join it only through a bus entry. \
             Segments whose X and Y deltas both exceed 0.01 mm are refused as invalid_argument \
             (reported on 'x2').",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "x1": { "type": "number" },
                    "y1": { "type": "number" },
                    "x2": { "type": "number" },
                    "y2": { "type": "number" }
                },
                "required": ["schematic", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_add_bus(args, ctx).await }
        ),
        tool!(
            "batch_add_bus",
            "Add multiple bus segments in a single file read/write cycle.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "buses": {
                        "type": "array",
                        "description": "List of {x1,y1,x2,y2} segments",
                        "items": {
                            "type": "object",
                            "properties": {
                                "x1": { "type": "number" }, "y1": { "type": "number" },
                                "x2": { "type": "number" }, "y2": { "type": "number" }
                            },
                            "required": ["x1", "y1", "x2", "y2"]
                        }
                    }
                },
                "required": ["schematic", "buses"]
            }),
            |args, ctx| async move { handle_batch_add_bus(args, ctx).await }
        ),
        tool!(
            "add_bus_entry",
            "Add a bus entry — the 45-degree tick that connects a wire to a bus. Required: a wire \
             and a bus that merely touch are NOT connected without one. 'x'/'y' are the end on \
             the wire side; 'direction' says which way the tick runs to reach the bus.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "x": { "type": "number", "description": "X of the wire-side end" },
                    "y": { "type": "number", "description": "Y of the wire-side end" },
                    "direction": {
                        "type": "string",
                        "description": "Which way the tick runs from 'at' to the bus",
                        "enum": ["down_right", "down_left", "up_right", "up_left"],
                        "default": "down_right"
                    }
                },
                "required": ["schematic", "x", "y"]
            }),
            |args, ctx| async move { handle_add_bus_entry(args, ctx).await }
        ),
        tool!(
            "connect_pins_to_bus",
            "Fan a set of pins out onto a bus: for each pin, a wire stub from the pin to the bus \
             entry, the bus entry itself, and a net label naming the member. This is the whole \
             connection — a stub without a label joins nothing, since bus membership is by name. \
             Give the bus's fixed coordinate ('bus_y' for a horizontal bus, 'bus_x' for a \
             vertical one); after schema validation, supplying both or neither is refused as \
             invalid_argument (reported on 'bus_y'). The bus segment itself is drawn separately \
             with add_bus.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "bus_y": { "type": "number", "description": "Y of a horizontal bus (omit if vertical)" },
                    "bus_x": { "type": "number", "description": "X of a vertical bus (omit if horizontal)" },
                    "connections": {
                        "type": "array",
                        "description": "List of {reference, pin_number, net} — net is the bus member name",
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "pin_number": { "type": "string" },
                                "net": { "type": "string" }
                            },
                            "required": ["reference", "pin_number", "net"]
                        }
                    },
                },
                "required": ["schematic", "connections"]
            }),
            |args, ctx| async move { handle_connect_pins_to_bus(args, ctx).await }
        ),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_add_bus(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let (x1, y1, x2, y2) = match read_xy_pair(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    if (x1 - x2).abs() > 0.01 && (y1 - y2).abs() > 0.01 {
        return Ok(invalid_arg(
            "x2",
            "Bus segment must be horizontal or vertical; align x1 with x2 or y1 with y2",
        ));
    }

    let content = match read_schematic_text(&sch_path)? {
        Ok(content) => content,
        Err(refusal) => return Ok(refusal),
    };
    let new_content =
        crate::tools::sch_wiring::insert_before_close(&content, &format_bus(x1, y1, x2, y2));
    if let Some(refusal) = crate::tools::replace_if_unchanged(
        &sch_path,
        "schematic",
        "add_bus",
        &content,
        new_content,
    )? {
        return Ok(refusal);
    }

    Ok(CallToolResult::json(&json!({
        "added": "bus",
        "from": { "x": x1, "y": y1 },
        "to": { "x": x2, "y": y2 }
    })))
}

async fn handle_batch_add_bus(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let items = match args["buses"].as_array() {
        Some(a) => a.clone(),
        None => return Ok(invalid_arg("buses", "missing or not an array")),
    };

    let mut inserts = String::new();
    let mut added: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for (i, item) in items.iter().enumerate() {
        let (x1, y1, x2, y2) = match read_xy_pair(item) {
            Ok(v) => v,
            Err(_) => {
                errors.push(format!("Segment {i}: needs x1, y1, x2, y2"));
                continue;
            }
        };
        if (x1 - x2).abs() > 0.01 && (y1 - y2).abs() > 0.01 {
            errors.push(format!("Segment {i}: must be horizontal or vertical"));
            continue;
        }
        inserts.push_str(&format_bus(x1, y1, x2, y2));
        added.push(json!({ "from": {"x": x1, "y": y1}, "to": {"x": x2, "y": y2} }));
    }

    let content = match read_schematic_text(&sch_path)? {
        Ok(content) => content,
        Err(refusal) => return Ok(refusal),
    };
    // Nothing to add: leave the sheet as it is.
    if !inserts.is_empty() {
        let new_content = crate::tools::sch_wiring::insert_before_close(&content, &inserts);
        if let Some(refusal) = crate::tools::replace_if_unchanged(
            &sch_path,
            "schematic",
            "batch_add_bus",
            &content,
            new_content,
        )? {
            return Ok(refusal);
        }
    }

    Ok(CallToolResult::json(&json!({
        "added_count": added.len(),
        "added": added,
        "errors": errors
    })))
}

async fn handle_add_bus_entry(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let raw = opt_str(args, "direction").unwrap_or("down_right");
    let Some(direction) = parse_direction(raw) else {
        return Ok(invalid_arg(
            "direction",
            format!("Unknown direction '{raw}'. Valid: down_right, down_left, up_right, up_left"),
        ));
    };

    let (content, tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refusal),
    };
    let new_content =
        crate::tools::sch_wiring::insert_before_close(&content, &format_bus_entry(x, y, direction));
    if let Some(refusal) = crate::tools::replace_if_unchanged(
        &sch_path,
        "schematic",
        "add_bus_entry",
        &content,
        new_content,
    )? {
        return Ok(refusal);
    }

    // Which end is the bus side is a fact about the sheet, not about the
    // request: the entry's `at` corner is wherever the caller put it. The
    // documented convention (x/y = wire side) only holds when the caller
    // follows it, and the response used to assert it unchecked — labelling
    // the on-bus corner `wire_side` for anyone who gave the bus point
    // instead (#329). Judge both corners against the sheet's actual bus
    // segments and only fall back to the convention when geometry cannot
    // decide.
    let far = (
        copperpour_sexp::geometry::round6(x + direction.size().0),
        copperpour_sexp::geometry::round6(y + direction.size().1),
    );
    let buses = copperpour_sexp::schematic::extract_buses(&tree);
    let on_bus = |p: (f64, f64)| {
        buses.iter().any(|bus| {
            copperpour_sexp::geometry::point_on_segment(
                p.0,
                p.1,
                bus.x1,
                bus.y1,
                bus.x2,
                bus.y2,
                crate::tools::sch_connectivity::COINCIDENT_TOLERANCE,
            )
        })
    };
    let (at_on_bus, far_on_bus) = (on_bus((x, y)), on_bus(far));
    let (bus_side, wire_side, note) = match (at_on_bus, far_on_bus) {
        (true, false) => ((x, y), far, None),
        (false, true) => (far, (x, y), None),
        (true, true) => (
            far,
            (x, y),
            Some(
                "both ends of this entry touch a bus; sides are reported from the documented convention (x/y = wire side)",
            ),
        ),
        (false, false) => (
            far,
            (x, y),
            Some(
                "no bus touches this entry; sides are reported from the documented convention (x/y = wire side)",
            ),
        ),
    };
    let mut response = json!({
        "added": "bus_entry",
        "wire_side": { "x": wire_side.0, "y": wire_side.1 },
        "bus_side": { "x": bus_side.0, "y": bus_side.1 }
    });
    if let Some(note) = note {
        response["note"] = json!(note);
    }
    Ok(CallToolResult::json(&response))
}

async fn handle_connect_pins_to_bus(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let conns = match args["connections"].as_array() {
        Some(a) => a.clone(),
        None => return Ok(invalid_arg("connections", "missing or not an array")),
    };
    let bus_y = opt_f64(args, "bus_y");
    let bus_x = opt_f64(args, "bus_x");
    let size = 2.54; // BusEntryDirection fixes the tick at one grid step

    let horizontal = match (bus_y, bus_x) {
        (Some(_), None) => true,
        (None, Some(_)) => false,
        _ => {
            return Ok(invalid_arg(
                "bus_y",
                "Give exactly one of 'bus_y' (horizontal bus) or 'bus_x' (vertical bus)",
            ));
        }
    };

    let (content, tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refusal),
    };
    let placed_pins = PlacedPins::new(&tree);

    let mut inserts = String::new();
    let mut added: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for conn in &conns {
        let (reference, pin_number, net) = match (
            conn["reference"].as_str(),
            conn["pin_number"].as_str(),
            conn["net"].as_str(),
        ) {
            (Some(r), Some(p), Some(n)) => (r, p, n),
            _ => {
                errors.push("Each connection needs reference, pin_number and net".into());
                continue;
            }
        };

        let (px, py) = match placed_pins.resolve(reference, pin_number) {
            Ok(pin) => pin.endpoint(),
            Err(refusal) => {
                errors.push(refusal.describe());
                continue;
            }
        };

        // The entry bridges the last `size` before the bus; the stub covers the
        // rest of the way from the pin.
        let (entry_x, entry_y, dx, dy, sx, sy) = if horizontal {
            let by = bus_y.unwrap();
            let dir = if by > py { 1.0 } else { -1.0 };
            let ey = by - dir * size;
            (px, ey, dir * size, dir * size, px, py)
        } else {
            let bx = bus_x.unwrap();
            let dir = if bx > px { 1.0 } else { -1.0 };
            let ex = bx - dir * size;
            (ex, py, dir * size, dir * size, px, py)
        };

        // Stub from the pin up to the entry's wire-side end. Zero-length when
        // the pin already sits there; KiCad rejects a degenerate wire.
        if (sx - entry_x).abs() > 0.01 || (sy - entry_y).abs() > 0.01 {
            inserts.push_str(&format_wire(sx, sy, entry_x, entry_y));
        }
        inserts.push_str(&format_bus_entry(entry_x, entry_y, entry_dir(dx, dy)));
        // The label is what actually puts this stub on the bus.
        let rot = if horizontal { 90.0 } else { 0.0 };
        inserts.push_str(&format_net_label(net, sx, sy, rot));

        added.push(json!({
            "reference": reference, "pin": pin_number, "net": net,
            "pin_at": { "x": px, "y": py },
            "entry_at": { "x": entry_x, "y": entry_y }
        }));
    }

    // Nothing to add: leave the sheet as it is.
    if !inserts.is_empty() {
        let new_content = crate::tools::sch_wiring::insert_before_close(&content, &inserts);
        if let Some(refusal) = crate::tools::replace_if_unchanged(
            &sch_path,
            "schematic",
            "connect_pins_to_bus",
            &content,
            new_content,
        )? {
            return Ok(refusal);
        }
    }

    Ok(CallToolResult::json(&json!({
        "connected_count": added.len(),
        "connected": added,
        "errors": errors
    })))
}

// ─── Helpers ──────────────────────────────────────────────────────────────────

/// Map a signed (dx, dy) tick offset onto KiCad's four bus-entry directions.
fn entry_dir(dx: f64, dy: f64) -> BusEntryDirection {
    match (dx > 0.0, dy > 0.0) {
        (true, true) => BusEntryDirection::DownRight,
        (false, true) => BusEntryDirection::DownLeft,
        (true, false) => BusEntryDirection::UpRight,
        (false, false) => BusEntryDirection::UpLeft,
    }
}

fn parse_direction(s: &str) -> Option<BusEntryDirection> {
    Some(match s {
        "down_right" => BusEntryDirection::DownRight,
        "down_left" => BusEntryDirection::DownLeft,
        "up_right" => BusEntryDirection::UpRight,
        "up_left" => BusEntryDirection::UpLeft,
        _ => return None,
    })
}

/// `add_bus` and `batch_add_bus` only splice text, so they read without
/// parsing; the tools that parse use `load_schematic_tree_or_refusal`.
fn read_schematic_text(path: &std::path::Path) -> anyhow::Result<Result<String, CallToolResult>> {
    super::read_file_or_refusal(path, "Schematic", "Cannot read schematic")
}

fn read_xy_pair(v: &serde_json::Value) -> Result<(f64, f64, f64, f64), CallToolResult> {
    Ok((
        require_f64(v, "x1")?,
        require_f64(v, "y1")?,
        require_f64(v, "x2")?,
        require_f64(v, "y2")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    mod structured_refusals {
        use super::*;
        use crate::mcp::{handler::McpHandler, protocol::ToolContent};
        use crate::test_support::RecordingCaptureSink;
        use crate::tools::ServerConfig;
        use serde_json::Value;

        const SHEET: &str = include_str!(
            "../../../copperpour-core/tests/fixtures/bus_connectivity_kicad10.kicad_sch"
        );
        const NON_UTF8_BYTES: &[u8] = &[0xff, 0xfe, 0x00, 0x28];

        fn parse_error_body(text: &str, case: &str) -> Value {
            serde_json::from_str(text)
                .unwrap_or_else(|e| panic!("{case}: expected structured error ({e}): {text}"))
        }

        fn assert_error(text: &str, expected: Value, case: &str) {
            let body = parse_error_body(text, case);
            assert_eq!(body["error"], expected, "{case}: {body}");
        }

        async fn call_served_error(handler: &McpHandler, tool: &str, args: Value) -> Value {
            let result = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 741, "method": "tools/call",
                    "params": {"name": tool, "arguments": args}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            assert_eq!(result["isError"], true, "{tool}: {result}");
            let text = result["content"][0]["text"].as_str().unwrap();
            parse_error_body(text, tool)
        }

        #[tokio::test]
        async fn direct_arguments_report_structured_refusals() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("bus.kicad_sch");
            let ctx = ToolContext::<crate::tools::Standalone>::new(
                ServerConfig::default(),
                std::sync::Arc::new(crate::router::ToolRouter::empty()),
            );

            let buses = handle_batch_add_bus(&json!({"schematic": path}), &ctx)
                .await
                .unwrap();
            let connections =
                handle_connect_pins_to_bus(&json!({"schematic": path, "connections": false}), &ctx)
                    .await
                    .unwrap();
            let entry = handle_add_bus_entry(
                &json!({"schematic": path, "x": 10, "y": 20, "direction": "sideways"}),
                &ctx,
            )
            .await
            .unwrap();
            for (result, field, reason) in [
                (buses, "buses", "missing or not an array"),
                (connections, "connections", "missing or not an array"),
                (
                    entry,
                    "direction",
                    "Unknown direction 'sideways'. Valid: down_right, down_left, up_right, up_left",
                ),
            ] {
                assert!(result.is_error, "{field}: {result:?}");
                let ToolContent::Text { text } = &result.content[0] else {
                    panic!("{field}: expected text");
                };
                assert_error(
                    text,
                    json!({
                        "kind": "invalid_argument", "field": field, "reason": reason
                    }),
                    field,
                );
            }
            assert!(!path.exists());
        }

        #[tokio::test]
        async fn served_refusals_leave_the_sheet_unchanged() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("bus.kicad_sch");
            let handler = crate::test_handler(ServerConfig {
                eager_toolsets: true,
                ..ServerConfig::default()
            })
            .await
            .unwrap();
            let reporter = RecordingCaptureSink::install(&handler);
            let axis_error = json!({
                "kind": "invalid_argument", "field": "bus_y",
                "reason": "Give exactly one of 'bus_y' (horizontal bus) or 'bus_x' (vertical bus)"
            });

            for (tool, mut args, expected) in [
                (
                    "add_bus",
                    json!({"x1": 10, "y1": 20, "x2": 30, "y2": 40}),
                    json!({
                        "kind": "invalid_argument",
                        "field": "x2",
                        "reason": "Bus segment must be horizontal or vertical; align x1 with x2 or y1 with y2"
                    }),
                ),
                (
                    "connect_pins_to_bus",
                    json!({"connections": []}),
                    axis_error.clone(),
                ),
                (
                    "connect_pins_to_bus",
                    json!({"connections": [], "bus_x": 10, "bus_y": 20}),
                    axis_error,
                ),
            ] {
                std::fs::write(&path, SHEET).unwrap();
                args["schematic"] = json!(path);
                let body = call_served_error(&handler, tool, args).await;
                assert_eq!(body["error"], expected, "{tool}: {body}");
                let message = body["message"].as_str().unwrap();
                assert!(
                    message.contains(expected["reason"].as_str().unwrap()),
                    "{tool}: {message}"
                );
                assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
            }

            let truncated = SHEET.trim_end().strip_suffix(')').unwrap();
            let path_display = path.display().to_string();
            for (tool, mut args) in [
                ("add_bus_entry", json!({"x": 10, "y": 20})),
                (
                    "connect_pins_to_bus",
                    json!({"connections": [], "bus_y": 20}),
                ),
            ] {
                std::fs::write(&path, truncated).unwrap();
                args["schematic"] = json!(path);
                let body = call_served_error(&handler, tool, args).await;
                assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
                assert_eq!(body["error"]["path"], path_display, "{tool}: {body}");
                let message = body["message"].as_str().unwrap();
                assert!(
                    message.starts_with(&format!(
                        "Cannot parse schematic '{path_display}': Parse error at offset "
                    )),
                    "{tool}: {body}"
                );
                assert_eq!(body["error"]["reason"], message, "{tool}: {body}");
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap(),
                    truncated,
                    "{tool} modified malformed sheet"
                );
            }

            // A KiCad-saved board parses but is not a schematic.
            let board = include_str!(
                "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pcb"
            );
            let root_reason = format!(
                "Cannot read schematic '{path_display}': expected a (kicad_sch ...) document"
            );
            for (tool, mut args) in [
                ("add_bus_entry", json!({"x": 10, "y": 20})),
                (
                    "connect_pins_to_bus",
                    json!({"connections": [], "bus_y": 20}),
                ),
            ] {
                std::fs::write(&path, board).unwrap();
                args["schematic"] = json!(path);
                let body = call_served_error(&handler, tool, args).await;
                assert_eq!(
                    body["error"],
                    json!({"kind": "malformed_file", "path": path_display, "reason": root_reason}),
                    "{tool}: {body}"
                );
                assert_eq!(body["message"], root_reason, "{tool}: {body}");
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap(),
                    board,
                    "{tool} modified the board"
                );
            }

            assert!(reporter.captured().is_empty());
        }

        #[tokio::test]
        async fn served_file_read_refusals_and_unexpected_io_errors() {
            let dir = tempfile::tempdir().unwrap();
            let handler = crate::test_handler(ServerConfig {
                eager_toolsets: true,
                ..ServerConfig::default()
            })
            .await
            .unwrap();
            let reporter = RecordingCaptureSink::install(&handler);

            // An unexpected I/O failure (reading a directory as a schematic)
            // stays `handler_error` and is still captured by the issue reporter.
            let dir_body = call_served_error(
                &handler,
                "add_bus",
                json!({"schematic": dir.path(), "x1": 10, "y1": 20, "x2": 30, "y2": 20}),
            )
            .await;
            assert_eq!(dir_body["error"]["kind"], "handler_error", "{dir_body}");
            let captured = reporter.captured();
            assert_eq!(captured.len(), 1, "{captured:?}");
            assert_eq!(captured[0].tool, "add_bus");
            assert_eq!(captured[0].error_kind, "handler_error");

            let tool_calls = |schematic: &std::path::Path| {
                [
                    (
                        "add_bus",
                        json!({"schematic": schematic, "x1": 10, "y1": 20, "x2": 30, "y2": 20}),
                    ),
                    (
                        "batch_add_bus",
                        json!({"schematic": schematic, "buses": [{"x1": 10, "y1": 20, "x2": 30, "y2": 20}]}),
                    ),
                    (
                        "add_bus_entry",
                        json!({"schematic": schematic, "x": 10, "y": 20}),
                    ),
                    (
                        "connect_pins_to_bus",
                        json!({"schematic": schematic, "bus_y": 20, "connections": []}),
                    ),
                ]
            };

            // The tools that parse read through the shared schematic loader,
            // which refuses a directory on `schematic`.
            for (tool, args) in tool_calls(dir.path()).into_iter().skip(2) {
                let body = call_served_error(&handler, tool, args).await;
                assert_eq!(
                    body["error"],
                    json!({
                        "kind": "invalid_argument", "field": "schematic",
                        "reason": format!(
                            "expected a schematic file, got a directory: '{}'",
                            dir.path().display()
                        )
                    }),
                    "{tool}: {body}"
                );
            }

            let missing = dir.path().join("missing.kicad_sch");
            let missing_display = missing.display().to_string();
            for (tool, args) in tool_calls(&missing) {
                let body = call_served_error(&handler, tool, args).await;
                assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
                assert_eq!(body["error"]["path"], missing_display, "{tool}: {body}");
                assert_eq!(
                    body["error"]["absolute_path"], missing_display,
                    "{tool}: {body}"
                );
                assert_eq!(
                    body["message"],
                    format!("Schematic not found: '{missing_display}'"),
                    "{tool}: {body}"
                );
                assert!(!missing.exists(), "{tool} created missing file");
            }

            let non_utf8 = dir.path().join("non_utf8.kicad_sch");
            std::fs::write(&non_utf8, NON_UTF8_BYTES).unwrap();
            let non_utf8_display = non_utf8.display().to_string();
            for (tool, args) in tool_calls(&non_utf8) {
                let body = call_served_error(&handler, tool, args).await;
                assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
                assert_eq!(body["error"]["path"], non_utf8_display, "{tool}: {body}");
                let reason = body["error"]["reason"].as_str().unwrap();
                assert!(
                    reason.to_ascii_lowercase().contains("utf-8"),
                    "{tool}: expected UTF-8 diagnostic in {body}"
                );
                assert_eq!(
                    body["message"],
                    format!("Cannot read schematic '{non_utf8_display}': {reason}"),
                    "{tool}: {body}"
                );
                assert_eq!(
                    std::fs::read(&non_utf8).unwrap(),
                    NON_UTF8_BYTES,
                    "{tool} modified non-UTF-8 file"
                );
            }

            // Expected refusals capture no further report.
            assert_eq!(reporter.captured().len(), 1);
        }
    }

    fn sheet_with_bus() -> (tempfile::TempDir, std::path::PathBuf) {
        let mut content = String::from(
            "(kicad_sch\n  (version 20260306)\n  (uuid \"11111111-1111-4111-8111-111111111111\")\n",
        );
        content.push_str(&format_bus(100.33, 100.33, 150.11, 100.33));
        content.push_str("\n)\n");
        copperpour_tool_api::test_support::temp_file("bus.kicad_sch", content)
    }

    async fn entry_response(path: &std::path::Path, x: f64, y: f64) -> serde_json::Value {
        let result = handle_add_bus_entry(
            &json!({ "schematic": path, "x": x, "y": y, "direction": "down_right" }),
            &crate::tools::ToolContext::<crate::tools::Standalone>::new(
                crate::tools::ServerConfig::default(),
                std::sync::Arc::new(crate::router::ToolRouter::empty()),
            ),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "add_bus_entry failed");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text");
        };
        serde_json::from_str(text).unwrap()
    }

    /// #329: which end touches the bus is a fact about the sheet. The caller
    /// here places the entry's `at` ON the bus (contrary to the documented
    /// x/y-is-the-wire-side convention, but exactly how people use it), and
    /// the response must label the corners from the geometry, not the
    /// convention — the old response called the on-bus corner `wire_side`,
    /// and a caller following it attached the wire to the bus itself, where
    /// it connects nothing.
    #[tokio::test]
    async fn bus_side_is_the_corner_that_actually_touches_the_bus() {
        let (_directory, path) = sheet_with_bus();
        let response = entry_response(&path, 120.65, 100.33).await;
        assert_eq!(response["bus_side"]["x"], 120.65, "{response}");
        assert_eq!(response["bus_side"]["y"], 100.33);
        assert_eq!(response["wire_side"]["x"], 123.19);
        assert_eq!(response["wire_side"]["y"], 102.87);
        assert!(
            response.get("note").is_none(),
            "geometry decided: {response}"
        );
    }

    /// The documented usage — x/y at the wire end, the tick running to the
    /// bus — keeps its labels, now confirmed by geometry rather than assumed.
    #[tokio::test]
    async fn the_documented_wire_side_placement_keeps_its_labels() {
        let (_directory, path) = sheet_with_bus();
        let response = entry_response(&path, 120.65, 97.79).await;
        assert_eq!(response["wire_side"]["x"], 120.65, "{response}");
        assert_eq!(response["wire_side"]["y"], 97.79);
        assert_eq!(response["bus_side"]["x"], 123.19);
        assert_eq!(response["bus_side"]["y"], 100.33);
        assert!(response.get("note").is_none(), "{response}");
    }

    /// With no bus near the entry, geometry cannot decide — the response
    /// falls back to the documented convention and says so instead of
    /// silently asserting.
    #[tokio::test]
    async fn a_floating_entry_reports_the_convention_and_says_so() {
        let (_directory, path) = sheet_with_bus();
        let response = entry_response(&path, 30.0, 30.0).await;
        assert_eq!(response["wire_side"]["x"], 30.0, "{response}");
        assert_eq!(response["bus_side"]["x"], 32.54);
        let note = response["note"].as_str().expect("note present");
        assert!(note.contains("no bus touches"), "{note}");
    }

    /// The sheet is a KiCad save, and stays laid out as one after both tools
    /// that add several items in one insert.
    #[tokio::test]
    async fn several_items_in_one_insert_keep_kicads_layout() {
        let (_directory, path) = copperpour_tool_api::test_support::temp_file(
            "bus.kicad_sch",
            include_str!(
                "../../../copperpour-core/tests/fixtures/move_connected_kicad10.kicad_sch"
            ),
        );
        let ctx = crate::tools::ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let buses = json!({ "schematic": path, "buses": [
            { "x1": 25.4, "y1": 190.5, "x2": 101.6, "y2": 190.5 },
            { "x1": 25.4, "y1": 195.58, "x2": 101.6, "y2": 195.58 }
        ] });
        let result = handle_batch_add_bus(&buses, &ctx).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        let pins = json!({ "schematic": path, "bus_y": 190.5, "connections": [
            { "reference": "R2", "pin_number": "1", "net": "D1" },
            { "reference": "R2", "pin_number": "2", "net": "D2" }
        ] });
        let result = handle_connect_pins_to_bus(&pins, &ctx).await.unwrap();
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(&path).unwrap();
        for added in [
            "(bus\n",
            "(bus_entry\n",
            "(label \"D1\"\n",
            "(label \"D2\"\n",
        ] {
            assert!(after.contains(added), "{added:?} was not added");
        }
        assert_eq!(copperpour_sexp::prettify(&after), after);
    }

    #[test]
    fn bus_sexp_is_a_bus_node_not_a_wire() {
        let s = format_bus(10.0, 20.0, 50.0, 20.0);
        assert!(s.starts_with("\n\t(bus\n"), "got {s}");
        assert!(s.contains("(xy 10 20) (xy 50 20)"));
    }

    /// `size` is the offset to the bus side, so the two ends are `at` and
    /// `at + size`. Getting the sign wrong puts the tick on the far side of the
    /// bus, where it connects nothing.
    #[test]
    fn entry_direction_follows_the_offset_signs() {
        assert!(matches!(
            entry_dir(2.54, 2.54),
            BusEntryDirection::DownRight
        ));
        assert!(matches!(
            entry_dir(-2.54, 2.54),
            BusEntryDirection::DownLeft
        ));
        assert!(matches!(entry_dir(2.54, -2.54), BusEntryDirection::UpRight));
        assert!(matches!(entry_dir(-2.54, -2.54), BusEntryDirection::UpLeft));
    }

    #[test]
    fn direction_names_round_trip() {
        for (name, dir) in [
            ("down_right", BusEntryDirection::DownRight),
            ("down_left", BusEntryDirection::DownLeft),
            ("up_right", BusEntryDirection::UpRight),
            ("up_left", BusEntryDirection::UpLeft),
        ] {
            assert_eq!(parse_direction(name).unwrap().size(), dir.size());
        }
        assert!(parse_direction("sideways").is_none());
    }

    #[test]
    fn all_four_tools_are_registered() {
        let names: Vec<_> = tools::<crate::tools::Standalone>()
            .iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "add_bus",
                "batch_add_bus",
                "add_bus_entry",
                "connect_pins_to_bus"
            ]
        );
    }
}
