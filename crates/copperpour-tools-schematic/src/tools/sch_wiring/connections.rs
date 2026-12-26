//! Pin-to-pin and pin-to-net connections via stub wires and labels.

use super::common::invalid_field;
use super::common::saved_wire_point;
use super::pin_contact::contact_instance_paths;
use super::routing::PinRoute;
use super::routing::RouteGuard;
use super::routing::route_between;
use super::routing::route_between_pins;
use super::routing::route_blocked;
use super::wires::add_missing_junctions;
use super::wires::cse_wires_to_sexp;
use super::wires::new_wire_junctions;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::outcome::{self, OutcomeStatus};
use crate::tools::sch_connectivity::schematic_pin_endpoint;
use crate::tools::sch_project_text::{disclose_assumed_ratios, saved_label_ratios};
use crate::tools::{
    NamedPin, PlacedPins, StubDirection, ToolContext, get_path, opt_bool, opt_f64, opt_str,
    require_f64, require_str,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    SexpError,
    geometry::round6,
    parser::parse_sexp,
    schematic::{extract_wires, parse_at},
    writer::write_atomic_if_unchanged,
};
use serde_json::json;

pub(crate) fn check_net_label_pin(reference: &str, pin: &NamedPin) -> Result<(), String> {
    // With a stub the wire starts here; without one the label is drawn here.
    if saved_wire_point(pin.endpoint()) != schematic_pin_endpoint(&pin.pin, pin.t) {
        return Err(format!(
            "{reference}.{}: KiCad would read the wire or label anchor away from the pin tip",
            pin.pin.number
        ));
    }
    Ok(())
}

pub(super) async fn handle_connect_to_net(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let direction = opt_str(args, "direction").unwrap_or("auto");
    let fixed_length = opt_f64(args, "stub_length");
    // A negative length would flip the stub's direction; 0 is a label on the
    // point with no wire, as in batch_connect_to_net.
    if fixed_length.is_some_and(|length| length < 0.0) {
        return Ok(invalid_field(
            "stub_length",
            "must be a finite number >= 0",
            "'stub_length' must be a finite number >= 0 (0 places the label on the point with no wire)",
        ));
    }
    let label_type = opt_str(args, "label_type").unwrap_or("net_label");

    // An unreadable sheet is a typed refusal naming it, not the dispatch
    // fallback `handler_error` an unclassified `?` gets (#1459), through
    // the one shared staged loader, as in `batch_connect_to_net` (#1417).
    let (source, tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refusal),
    };

    // Name the pin, or give its coordinates. A named anchor must match where
    // KiCad reads the pin, not just where the planner would draw it.
    let unpaired = |missing: &str| {
        invalid_field(
            missing,
            "'reference' and 'pin_number' go together",
            "'reference' and 'pin_number' must be given together",
        )
    };
    let (pin_x, pin_y, outward) = match (opt_str(args, "reference"), opt_str(args, "pin_number")) {
        (Some(reference), Some(pin_number)) => {
            match PlacedPins::new(&tree).resolve(reference, pin_number) {
                Ok(pin) => {
                    if let Err(reason) = check_net_label_pin(reference, &pin) {
                        let message = format!("connect_to_net did not place a label: {reason}");
                        return Ok(CallToolResult::error_kind(
                            ToolErrorKind::PlanBlocked {
                                operation: "connect_to_net".into(),
                                reasons: vec![reason],
                            },
                            message,
                        ));
                    }
                    let (x, y) = pin.endpoint();
                    (x, y, Some(pin.outward()))
                }
                Err(refusal) => {
                    return Ok(
                        refusal.result("connect", "Give pin_x + pin_y for the one you mean.")
                    );
                }
            }
        }
        (Some(_), None) => return Ok(unpaired("pin_number")),
        (None, Some(_)) => return Ok(unpaired("reference")),
        (None, None) => match (require_f64(args, "pin_x"), require_f64(args, "pin_y")) {
            (Ok(x), Ok(y)) => (x, y, None),
            // Structured, not free text: a missing coordinate is an
            // InvalidArgument like any other, and the reason names the way in
            // that the caller did not take.
            (x, _) => {
                let field = if x.is_err() { "pin_x" } else { "pin_y" };
                return Ok(invalid_field(
                    field,
                    "give either 'reference' + 'pin_number' or 'pin_x' + 'pin_y'",
                    format!(
                        "Missing '{field}': give either 'reference' + 'pin_number' \
                         or 'pin_x' + 'pin_y'"
                    ),
                ));
            }
        },
    };

    // Where the stub goes, and how the label at its end must read: text
    // running back over the symbol covers its pin names (pin_label_rotation).
    let outward = outward.or_else(|| crate::tools::pin_outward_at(&tree, pin_x, pin_y));
    let pin = (pin_x, pin_y);
    let dirs = crate::tools::stub_directions(direction, outward);
    let exits = crate::tools::junction_exit_points(&tree);
    const LENGTHS: [f64; 3] = [2.54, 5.08, 7.62];
    let lengths = fixed_length
        .as_ref()
        .map_or(LENGTHS.as_slice(), std::slice::from_ref);
    let scratch = || cse::Schematic::from_source(&sch_path, source.as_str());
    // A label on the anchor introduces no extra joins through a wire.
    let guard = if fixed_length == Some(0.0) {
        None
    } else {
        let guard = match stub_route_guard(scratch()?, pin, label_type, &net, &[])? {
            Ok(guard) => guard,
            Err(reasons) => return Ok(route_blocked("connect_to_net", reasons)),
        };
        Some(guard)
    };

    let (ratios, text_ratios) = saved_label_ratios(&sch_path);
    let mut selected = None;
    let mut refused = Vec::new();
    'directions: for dir in dirs {
        for &length in lengths {
            let mut candidate = scratch()?;
            let (label_uuid, wire_uuid) =
                add_net_stub(&mut candidate, &exits, pin, &dir, length, label_type, &net);
            let content = candidate.to_source();
            let after = parse_sexp(&content)?;
            if let Some(reason) = guard
                .as_ref()
                .and_then(|guard| guard.refusal_in(&format!("{} stub", dir.name), &after))
            {
                // A pin at the end of a short stub can block longer tries too.
                if !refused.contains(&reason) {
                    refused.push(reason);
                }
                continue;
            }
            let mut changed_uuids = vec![label_uuid.as_str()];
            changed_uuids.extend(wire_uuid.as_deref());
            let clearance = crate::tools::sch_analysis::added_clearance_findings(
                &tree,
                &after,
                &changed_uuids,
                ratios,
            );
            let clear = clearance.findings.is_empty();
            if selected.is_none() || clear {
                selected = Some((content, after, dir, label_uuid, wire_uuid, clearance));
                if clear {
                    break 'directions;
                }
            }
        }
    }
    let Some((content, after, dir, label_uuid, wire_uuid, clearance)) = selected else {
        return Ok(route_blocked("connect_to_net", refused));
    };
    let tag = if label_type == "global_label" {
        "global_label"
    } else {
        "label"
    };
    let (label_x, label_y, label_rot) = after
        .find_all(tag)
        .into_iter()
        .find(|node| node.find_str("uuid") == Some(label_uuid.as_str()))
        .and_then(parse_at)
        .ok_or_else(|| anyhow::anyhow!("prepared stub label has no saved position"))?;
    let wire = wire_uuid
        .map(|uuid| {
            extract_wires(&after)
                .into_iter()
                .find(|wire| wire.uuid.as_deref() == Some(uuid.as_str()))
                .ok_or_else(|| anyhow::anyhow!("prepared stub wire has no saved endpoints"))
        })
        .transpose()?;
    write_atomic_if_unchanged(&sch_path, &source, &content)?;

    let mut body = json!({
        "connected": net,
        "direction": dir.name,
        "wire": wire.as_ref().map(|w| json!({ "x1": pin_x, "y1": pin_y, "x2": w.x2, "y2": w.y2 })),
        "label": { "x": label_x, "y": label_y, "rotation": label_rot },
        "stub_length": wire.map_or(0.0, |w| round6(w.length())),
        "text_overlaps": clearance.findings,
        "bounds_unresolved": clearance.bounds_unresolved,
    });
    disclose_assumed_ratios(&mut body, &text_ratios);
    Ok(CallToolResult::json(&body))
}

pub(super) fn stub_route_guard(
    mut asked: cse::Schematic,
    pin: (f64, f64),
    label_type: &str,
    net: &str,
    requested: &[(f64, f64)],
) -> anyhow::Result<Result<RouteGuard, Vec<String>>> {
    add_stub_label(&mut asked, label_type, net, pin, 0.0);
    let before = parse_sexp(&asked.to_source())?;
    Ok(RouteGuard::new(&before, pin, requested).ok_or_else(|| {
        vec![format!(
            "cannot check what the stub would join: {}",
            crate::tools::UNRESOLVED_PIN_GEOMETRY
        )]
    }))
}

/// Draw `connect_to_net`'s stub: a wire `stub_length` from `pin` along `dir`
/// with the junctions it needs, and a net or global label at its end. Returns
/// the UUIDs of the label and the optional wire.
pub(super) fn add_net_stub(
    sch: &mut cse::Schematic,
    exits: &[(f64, f64)],
    pin: (f64, f64),
    dir: &StubDirection,
    stub_length: f64,
    label_type: &str,
    net: &str,
) -> (String, Option<String>) {
    let end = dir.end(pin, stub_length);
    // A zero-length stub is a label on the point: no degenerate wire.
    let wire = (stub_length > 0.0).then(|| add_stub_wire(sch, exits, pin, end));
    let label = add_stub_label(sch, label_type, net, end, dir.label_rotation);
    (label, wire)
}

/// The first of `dirs` along which [`add_net_stub`] from `pin` joins nothing
/// beyond the net the caller asked for (#117): what a label named `net` on
/// `pin` would join, and the nets at `requested`. A stub ending on or running
/// over another pin dots it, and joins it to that net.
///
/// The inner `Err` holds one reason per direction tried, or why none could be
/// checked.
#[allow(clippy::too_many_arguments)]
pub(crate) fn clear_stub_direction(
    sch: &cse::Schematic,
    exits: &[(f64, f64)],
    pin: (f64, f64),
    dirs: &[StubDirection],
    stub_length: f64,
    label_type: &str,
    net: &str,
    requested: &[(f64, f64)],
) -> anyhow::Result<Result<StubDirection, Vec<String>>> {
    let source = sch.to_source();
    let scratch = || cse::Schematic::from_source(sch.filepath(), source.as_str());
    let guard = match stub_route_guard(scratch()?, pin, label_type, net, requested)? {
        Ok(guard) => guard,
        Err(reasons) => return Ok(Err(reasons)),
    };
    let mut refused = Vec::new();
    for dir in dirs {
        let mut stubbed = scratch()?;
        add_net_stub(&mut stubbed, exits, pin, dir, stub_length, label_type, net);
        match guard.refusal(&format!("{} stub", dir.name), &stubbed.to_source())? {
            Some(reason) => refused.push(reason),
            None => return Ok(Ok(*dir)),
        }
    }
    Ok(Err(refused))
}

/// The wire half of [`add_net_stub`]: the wire, plus the junction dots
/// [`new_wire_junctions`] calls for.
pub(crate) fn add_stub_wire(
    sch: &mut cse::Schematic,
    exits: &[(f64, f64)],
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
) -> String {
    // T-junction detection for the wire stub
    let mut existing_wires = cse_wires_to_sexp(sch);
    existing_wires.push(copperpour_sexp::schematic::Wire {
        x1,
        y1,
        x2,
        y2,
        uuid: None,
    });
    let junctions = new_wire_junctions(&existing_wires, exits, (x1, y1), (x2, y2));

    let uuid = sch.add_wire(x1, y1, x2, y2).uuid.clone();
    add_missing_junctions(sch, &junctions);
    uuid
}

/// The label half of [`add_net_stub`].
pub(crate) fn add_stub_label(
    sch: &mut cse::Schematic,
    label_type: &str,
    net: &str,
    (x, y): (f64, f64),
    rotation: f64,
) -> String {
    // set_rotation, not `at.rotation = …`: a bare rotation leaves `effects`
    // unset, and KiCad then centres the text on the anchor (#43).
    match label_type {
        "global_label" => {
            sch.add_global_label(net, "input", x, y);
            let idx = sch.global_labels.len() - 1;
            let gl = sch.global_labels.get_mut(idx).expect("just pushed");
            gl.set_rotation(rotation);
            gl.uuid.clone()
        }
        _ => {
            let label = sch.add_label(net, x, y);
            label.set_rotation(rotation);
            label.uuid.clone()
        }
    }
}

pub(super) async fn handle_connect_pins(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "connect_pins";
    let sch_path = get_path(args, "schematic")?;
    let ref1 = match require_str(args, "ref1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin1 = match require_str(args, "pin1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let ref2 = match require_str(args, "ref2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin2 = match require_str(args, "pin2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let detour = match opt_bool(args, "detour") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let target = sch_path.display().to_string();
    let refused = |result| outcome::refused_before_write(result, &target, 1);
    let complete = |body, source| {
        outcome::attach(
            CallToolResult::json(&body),
            outcome::summary(OutcomeStatus::Complete, &target, source, 1, 1, 0, None),
        )
    };

    let failed_preflight = |result| {
        outcome::attach(
            result,
            outcome::summary(
                OutcomeStatus::Failed,
                &target,
                "preflight",
                1,
                0,
                1,
                Some(outcome::retry_whole_request()),
            ),
        )
    };

    // An unreadable sheet is the shared loader's typed refusal, as in the
    // other connect tools (#1516). A lock-stage failure stays
    // `handler_error`; both keep this tool's outcome envelope.
    let (content, tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path) {
        Ok(Ok(snapshot)) => snapshot,
        Ok(Err(refusal)) => return Ok(failed_preflight(refusal)),
        Err(error) => return Ok(failed_preflight(connect_pins_legacy_error(error))),
    };
    let pins = PlacedPins::new(&tree);
    // No coordinate form here: an ambiguous pin is wired by its endpoint.
    const RECOVERY: &str = "Call add_schematic_connection with the endpoint of the one you mean.";
    let from = match pins.resolve(&ref1, &pin1) {
        Ok(pin) => pin,
        Err(refusal) => return Ok(refused(refusal.result("connect", RECOVERY))),
    };
    let to = match pins.resolve(&ref2, &pin2) {
        Ok(pin) => pin,
        Err(refusal) => return Ok(refused(refusal.result("connect", RECOVERY))),
    };
    // Route wire(s) between the two pin endpoints
    let (ratios, text_ratios) = saved_label_ratios(&sch_path);
    let instance_paths = std::cell::OnceCell::new();
    let routed = match route_between_pins(&content, &tree, &from, &to, detour, ratios, || {
        instance_paths
            .get_or_init(|| contact_instance_paths(&sch_path, &tree))
            .as_deref()
    }) {
        Ok(Ok(PinRoute::Drawn(routed))) => routed,
        Ok(Ok(PinRoute::AlreadyConnected { x, y })) => {
            return Ok(complete(
                json!({"already_connected": true, "x": x, "y": y}),
                "saved_file",
            ));
        }
        Ok(Err(refusal)) => {
            let hint = refusal.detour_hint();
            return Ok(refused(refusal.result(OPERATION, hint)));
        }
        Err(error) => return Ok(refused(connect_pins_legacy_error(error))),
    };

    if let Err(error) = write_atomic_if_unchanged(&sch_path, &content, &routed.content) {
        if let SexpError::ReadbackMismatch { path } = &error {
            return Ok(outcome::attach(
                crate::tools::readback_mismatch_result(path, OPERATION),
                outcome::summary(
                    OutcomeStatus::Uncertain,
                    &target,
                    "saved_file",
                    1,
                    0,
                    1,
                    Some(outcome::inspect_before_retry()),
                ),
            ));
        }
        // For this writer all other errors precede replacement.
        let result = match &error {
            SexpError::Conflict { path } => crate::tools::revision_conflict_result(path, OPERATION),
            _ => crate::tools::kicad_editor_lock(&error)
                .map(|lock| crate::mcp::handler::editor_lock_result(&lock, OPERATION))
                .or_else(|| crate::tools::non_regular_write_refusal(&error, OPERATION))
                .unwrap_or_else(|| connect_pins_legacy_error(error)),
        };
        return Ok(refused(result));
    }

    // The route can stop at a wire short of either pin.
    let ((x1, y1), (x2, y2)) = (from.endpoint(), to.endpoint());
    let mut body = routed.report();
    body["connected"] = json!({
        "from": { "ref": ref1, "pin": pin1, "x": x1, "y": y1 },
        "to":   { "ref": ref2, "pin": pin2, "x": x2, "y": y2 }
    });
    disclose_assumed_ratios(&mut body, &text_ratios);
    Ok(complete(body, "saved_file_readback"))
}

// Keep the served error for failures that previously reached dispatch unclassified.
fn connect_pins_legacy_error(error: impl std::fmt::Display) -> CallToolResult {
    let reason = error.to_string();
    let message = format!("Tool error: {reason}");
    CallToolResult::error_kind(ToolErrorKind::HandlerError { reason }, message)
}

pub(super) async fn handle_add_schematic_connection(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    // As in `connect_to_net` above: an unreadable sheet is the typed
    // refusal from the shared staged loader, not `handler_error` (#1459).
    // Only the source is routed on; the tree is the loader's proof that
    // the sheet parses as a `(kicad_sch ...)`.
    let (content, _tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refusal),
    };
    let (ratios, text_ratios) = saved_label_ratios(&sch_path);
    let routed = match route_between(&content, x1, y1, x2, y2, ratios)? {
        Ok(routed) => routed,
        Err(refusal) => return Ok(refusal.result("add_schematic_connection", None)),
    };

    write_atomic_if_unchanged(&sch_path, &content, &routed.content)?;
    let mut body = json!({
        "connected": { "from": [x1, y1], "to": [x2, y2] },
        "path": routed.path,
        "symbols_crossed": routed.symbols_crossed
    });
    disclose_assumed_ratios(&mut body, &text_ratios);
    Ok(CallToolResult::json(&body))
}
