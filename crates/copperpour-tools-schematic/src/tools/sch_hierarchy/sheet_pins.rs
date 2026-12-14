//! Sheet pin geometry, validation and the sheet-pin lifecycle handlers
//! (`import_sheet_pins`, `add_sheet_pin`, `edit_sheet_pin`, `delete_sheet_pin`,
//! `validate_sheet_pins`).

use super::sheet_files::{
    argument_refusal, commit_edited_sheet_item, parent_dir, sheet_not_found, MAX_HIERARCHY_DEPTH,
};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{
    get_path, invalid_arg, opt_f64, opt_str, require_f64, require_str, ToolContext,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::writer::read_consistent;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// A sheet pin's shapes, and the hierarchical and global label's.
pub(crate) const ALLOWED_PIN_TYPES: &[&str] =
    &["input", "output", "bidirectional", "tri_state", "passive"];
const SHEET_PIN_SPACING_MM: f64 = 2.54;

/// Slack for turning a coordinate into a slot index.
///
/// Both directions of the conversion divide by the spacing, and neither the
/// spacing nor a span subtraction is exact in binary. A thousandth of the
/// nanometre KiCad stores a coordinate in is far below anything a file can
/// express and far above the error the division introduces.
const SLOT_EPSILON: f64 = 1e-9;
pub(super) const SHEET_PIN_SIDE_DESC: &str =
    "Which edge of the sheet box the pin sits on. This is what KiCad reads the pin's \
     orientation from (right 0°, top 90°, left 180°, bottom 270°); it is not \
     inferred from the position. When given, the position must already be on that edge or \
     the call is refused, because KiCad would otherwise move the pin to the named edge on \
     load. Default: 'right', which is what these tools have always written.";

pub(super) const EDIT_SHEET_PIN_SIDE_DESC: &str =
    "Which edge of the sheet box the pin sits on. This is what KiCad reads the pin's \
     orientation from (right 0°, top 90°, left 180°, bottom 270°). When given, the position \
     the pin ends up with must be on that edge or the call is refused, because KiCad would \
     otherwise move the pin to the named edge on load. When omitted with x+y, the side follows \
     the new position: on another edge, the pin takes that edge; on its own edge or a corner \
     of it, the pin keeps its side; on a corner of two other edges, it takes the first of \
     right, left, top, bottom; on no edge, the side is left unchanged. Omitted without x+y, \
     the side is left unchanged.";
pub(super) fn validate_pin_type(pin_type: &str) -> Result<(), CallToolResult> {
    if ALLOWED_PIN_TYPES.contains(&pin_type) {
        Ok(())
    } else {
        Err(argument_refusal(
            "pin_type",
            format!(
                "Invalid pin_type '{}' — must be one of: {}",
                pin_type,
                ALLOWED_PIN_TYPES.join(", ")
            ),
        ))
    }
}

/// The four sheet-box edges a pin may sit on, in the order the schema lists them.
const SHEET_PIN_SIDES: &[&str] = &["right", "left", "top", "bottom"];

/// One nanometre in millimetres — KiCad's own schematic resolution, and so the
/// most a pin position may differ from an edge before it is a different point.
const SHEET_PIN_EDGE_TOLERANCE_MM: f64 = 1e-6;

/// The rotation KiCad reads as "this pin is on that edge".
///
/// KiCad does not derive a sheet pin's edge from its position: the rotation in
/// the pin's `at` selects the edge, and a pin whose position sits on a
/// different one is *relocated* on load. So the rotation is the side, and
/// writing the wrong one produces a file that stops describing what the editor
/// shows.
fn rotation_for_sheet_pin_side(side: &str) -> Option<f64> {
    match side {
        "right" => Some(0.0),
        "top" => Some(90.0),
        "left" => Some(180.0),
        "bottom" => Some(270.0),
        _ => None,
    }
}

/// Inverse of [`rotation_for_sheet_pin_side`], so a response can name the side
/// the written pin actually carries instead of echoing the requested one.
/// `None` for a rotation KiCad does not map to an edge.
fn sheet_pin_side_for_rotation(rotation: Option<f64>) -> Option<&'static str> {
    let rotation = rotation?;
    SHEET_PIN_SIDES
        .iter()
        .copied()
        .find(|side| rotation_for_sheet_pin_side(side) == Some(rotation))
}

/// Accept a `side` argument, returning the rotation it selects.
fn sheet_pin_rotation_for(side: &str) -> Result<f64, CallToolResult> {
    rotation_for_sheet_pin_side(side).ok_or_else(|| {
        invalid_arg(
            "side",
            &format!(
                "'{}' is not a sheet edge — must be one of: {}",
                side,
                SHEET_PIN_SIDES.join(", ")
            ),
        )
    })
}

/// The rotation for a new pin on `side`, refused on `field` unless (x, y)
/// lies on that edge of the sheet box.
pub(in crate::tools) fn checked_pin_rotation(
    sheet: &cse::Sheet,
    side: &str,
    (x, y): (f64, f64),
    field: &str,
) -> Result<f64, CallToolResult> {
    let rotation = sheet_pin_rotation_for(side)?;
    match sheet_edge_problem(SheetBox::of(sheet), sheet.name(), side, x, y) {
        Some((_, reason)) => Err(invalid_arg(field, &reason)),
        None => Ok(rotation),
    }
}

/// A sheet block's box: top-left corner plus size, in schematic millimetres.
#[derive(Clone, Copy)]
pub(super) struct SheetBox {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl SheetBox {
    pub(super) fn of(sheet: &cse::Sheet) -> Self {
        let (x, y) = sheet.position();
        SheetBox {
            x,
            y,
            width: sheet.width,
            height: sheet.height,
        }
    }

    /// The edge `side` names, or `None` for a name that is not one.
    fn edge(&self, side: &str) -> Option<SheetEdge> {
        let (axis, coordinate) = match side {
            "right" => ("x", self.x + self.width),
            "left" => ("x", self.x),
            "top" => ("y", self.y),
            "bottom" => ("y", self.y + self.height),
            _ => return None,
        };
        let (span_axis, span_start, span_end) = if axis == "x" {
            ("y", self.y, self.y + self.height)
        } else {
            ("x", self.x, self.x + self.width)
        };
        Some(SheetEdge {
            axis,
            coordinate,
            span_axis,
            span_start,
            span_end,
        })
    }
}

/// The rotation of the edge a moved pin now sits on, or `None` to leave it alone.
///
/// A pin moved to another edge without a `side` keeps the rotation of the old
/// one, and KiCad would then relocate it on load. A position on the edge it
/// already names, including a corner it shares, stays as it is, and a position
/// on no edge is left for the existing `side`-less behaviour. A corner of two
/// edges the pin is not on takes the first of them in [`SHEET_PIN_SIDES`]
/// (right, left, top, bottom).
fn rotation_for_moved_pin(
    sheet_box: SheetBox,
    x: f64,
    y: f64,
    current: Option<f64>,
) -> Option<f64> {
    let on_edge = |side: &str| {
        let Some(edge) = sheet_box.edge(side) else {
            return false;
        };
        let (fixed, along) = if edge.axis == "x" { (x, y) } else { (y, x) };
        (fixed - edge.coordinate).abs() <= SHEET_PIN_EDGE_TOLERANCE_MM
            && along >= edge.span_start - SHEET_PIN_EDGE_TOLERANCE_MM
            && along <= edge.span_end + SHEET_PIN_EDGE_TOLERANCE_MM
    };
    let sides: Vec<&str> = SHEET_PIN_SIDES
        .iter()
        .copied()
        .filter(|side| on_edge(side))
        .collect();
    if sides
        .iter()
        .any(|side| rotation_for_sheet_pin_side(side) == current)
    {
        return None;
    }
    sides
        .first()
        .and_then(|side| rotation_for_sheet_pin_side(side))
}

/// One edge of a sheet box: the axis a pin on it is pinned to and the
/// coordinate it must hold there, plus how far the edge runs along the other
/// axis. KiCad constrains a pin on both — a position past a corner is clamped
/// to that corner, corners themselves included.
struct SheetEdge {
    axis: &'static str,
    coordinate: f64,
    span_axis: &'static str,
    span_start: f64,
    span_end: f64,
}

/// Refuse a position that is not on the edge the caller named.
///
/// KiCad would accept the write and then move the pin to the edge the rotation
/// selects, leaving the tool reporting a position the editor does not use. A
/// refusal at Copperpour's boundary is the only point at which the caller still
/// learns that the request cannot be carried out.
fn ensure_pin_is_on_sheet_edge(
    sheet_box: SheetBox,
    sheet_name: &str,
    side: &str,
    x: f64,
    y: f64,
) -> Result<(), CallToolResult> {
    match sheet_edge_problem(sheet_box, sheet_name, side, x, y) {
        Some((axis, reason)) => Err(invalid_arg(axis, &reason)),
        None => Ok(()),
    }
}

/// The axis and reason when (x, y) is not on `side` of the box.
fn sheet_edge_problem(
    sheet_box: SheetBox,
    sheet_name: &str,
    side: &str,
    x: f64,
    y: f64,
) -> Option<(&'static str, String)> {
    let edge = sheet_box.edge(side)?;
    let coordinate_on = |axis: &str| if axis == "x" { x } else { y };

    let axis = edge.axis;
    let actual = coordinate_on(axis);
    let expected = edge.coordinate;
    if (actual - expected).abs() > SHEET_PIN_EDGE_TOLERANCE_MM {
        return Some((
            axis,
            format!(
                "{axis} = {actual} is not on the '{side}' edge of sheet '{sheet_name}', which is \
                 {axis} = {expected}. KiCad relocates a sheet pin whose position and side \
                 disagree, so the pin would not stay where this call puts it"
            ),
        ));
    }

    // On the right line but past the end of it: KiCad pulls the pin back to the
    // corner, which is the same failure one axis over.
    let span_axis = edge.span_axis;
    let along = coordinate_on(span_axis);
    let (start, end) = (edge.span_start, edge.span_end);
    if along < start - SHEET_PIN_EDGE_TOLERANCE_MM || along > end + SHEET_PIN_EDGE_TOLERANCE_MM {
        return Some((
            span_axis,
            format!(
                "{span_axis} = {along} is past the end of the '{side}' edge of sheet \
                 '{sheet_name}', which runs from {span_axis} = {start} to {end}. KiCad clamps a \
                 sheet pin to the nearest corner rather than leaving it off the box, so the pin \
                 would not stay where this call puts it"
            ),
        ));
    }
    None
}

/// Refuse a whole import that would run an edge past its corner.
///
/// `import_sheet_pins` derives every position itself, so the caller cannot see
/// the overflow in its own arguments the way `add_sheet_pin`'s caller can. The
/// message therefore has to say how many pins the edge holds and how far down it
/// is already filled, and that nothing was written — the import is refused entire.
///
/// `filled_through` is a slot, not a pin count: an edge holding two pins in slots
/// 1 and 3 is filled through slot 3, and saying it "carries 2" would leave the
/// reader unable to work out why the import ran out of room.
/// How many 2.54 mm slots an edge has room for, counting from the corner.
///
/// Both the refusal below and `import_sheet_pins` need this number, and they
/// have to agree: the import decides a pin is off the edge by it, and the
/// refusal tells the caller how many the edge holds. Two copies of the
/// expression could drift into saying different things about the same edge.
pub(super) fn sheet_pin_edge_capacity(sheet_box: SheetBox, side: &str) -> usize {
    sheet_box
        .edge(side)
        .map(|edge| {
            // The span is a subtraction, so an edge that is an exact number of
            // slots long rarely divides to an exact integer: a 5.08 mm edge at
            // y = 50 measures 5.079999999999998, and an untoleranced floor()
            // calls it one slot instead of two. That undercount is not cosmetic
            // — it decides which pins count as being on the edge at all, so it
            // strands a valid last-slot pin and lets an import write over it.
            (((edge.span_end - edge.span_start) / SHEET_PIN_SPACING_MM) + SLOT_EPSILON).floor()
                as usize
        })
        .unwrap_or(0)
}

fn sheet_pin_edge_is_full(
    sheet_box: SheetBox,
    sheet_name: &str,
    side: &str,
    filled_through: usize,
    free_below: usize,
    first_that_did_not_fit: &str,
) -> CallToolResult {
    let capacity = sheet_pin_edge_capacity(sheet_box, side);
    // One pin parked at the far end fills the edge "through" its slot while
    // leaving the slots before it empty. Telling that caller to enlarge the
    // sheet sends them to the wrong remedy, so the gap is named instead.
    let gaps = if free_below > 0 {
        format!(
            " {free_below} slot(s) before it are empty, but an import continues after the \
             furthest pin rather than filling gaps, so moving or deleting the outlying pin is \
             the smaller fix here."
        )
    } else {
        String::new()
    };
    // An edge with nothing on it is not "filled through slot 0".
    let filled = if filled_through == 0 {
        "is empty".to_string()
    } else {
        format!("is already filled through slot {filled_through}")
    };
    let message = format!(
        "The '{side}' edge of sheet '{sheet_name}' holds {capacity} sheet pins at \
         {SHEET_PIN_SPACING_MM} mm apart and {filled}, \
         so '{first_that_did_not_fit}' \
         and everything after it would be placed past a corner. KiCad clamps such a pin back onto \
         the box, piling the overflow on the corner instead of leaving it where it was written, \
         so the import is refused entire and nothing was written.{gaps} Enlarge the sheet with \
         edit_sheet, or import onto more than one side."
    );
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "import_sheet_pins".to_string(),
            reasons: vec![format!(
                "the '{side}' edge of sheet '{sheet_name}' has no slot for \
                 '{first_that_did_not_fit}'"
            )],
        },
        message,
    )
}

/// Read one sheet pin back off the file a write has just committed, so a
/// response can describe the pin that was *saved* rather than the request that
/// produced it.
///
/// The two are not interchangeable. The schematic writer holds six decimal
/// places, so a finer position reaches the file rounded and a response that
/// restated its arguments would name a position no reader will ever see. More
/// to the point, `side` exists precisely because a sheet pin does not always
/// end up where the caller put it — a response that echoes the request cannot
/// report that, which would leave the argument unable to prevent the failure it
/// was added for.
fn read_back_sheet_pin(
    path: &Path,
    sheet_name: &str,
    pin_name: &str,
) -> anyhow::Result<cse::SheetPin> {
    let saved = cse::Schematic::load(path)?;
    let sheet = saved.sheets.by_name(sheet_name).ok_or_else(|| {
        anyhow::anyhow!("sheet '{sheet_name}' is not in the schematic that was just written")
    })?;
    sheet.pin_by_name(pin_name).cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "pin '{pin_name}' is not on sheet '{sheet_name}' in the schematic that was just \
             written"
        )
    })
}
pub(super) async fn handle_import_sheet_pins(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let side = opt_str(args, "side").unwrap_or("right").to_string();
    let rotation = match sheet_pin_rotation_for(&side) {
        Ok(r) => r,
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let mut parent = cse::Schematic::load(&sch_path)?;
    let dir = parent_dir(&sch_path);

    let (child_path, sheet_x, sheet_y, sheet_w, sheet_h) = match parent.sheets.by_name(&sheet_name)
    {
        Some(s) => {
            let (x, y) = s.position();
            (dir.join(s.file()), x, y, s.width, s.height)
        }
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };

    if !child_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&child_path),
            format!(
                "Child file '{}' not found on disk — cannot read its hierarchical labels",
                child_path.display()
            ),
        ));
    }
    let child = cse::Schematic::load(&child_path)?;
    let label_names: Vec<(String, String)> = child
        .hierarchical_labels
        .iter()
        .map(|l| {
            (
                l.text.clone(),
                l.shape.clone().unwrap_or_else(|| "passive".to_string()),
            )
        })
        .collect();

    let sheet = parent
        .sheets
        .by_name_mut(&sheet_name)
        .expect("looked up above");
    let sheet_uuid = sheet.uuid.clone();
    let sheet_box = SheetBox::of(sheet);

    // A left/right edge runs down the box, so pins stack in y along it; a
    // top/bottom edge runs across, so they stack in x. Either way the pinned
    // coordinate is the edge's own, and the rotation says which edge that is.
    let stacks_in_y = side == "right" || side == "left";
    let edge_x = if side == "right" {
        sheet_x + sheet_w
    } else {
        sheet_x
    };
    let edge_y = if side == "bottom" {
        sheet_y + sheet_h
    } else {
        sheet_y
    };

    // The stack continues after the pin that reaches furthest down *this* edge.
    // How many pins are on the edge does not say where they are: an edge holding
    // pins in slots 1 and 3 holds two, and starting at slot 3 puts the import on
    // top of the second one. Only the coordinate can answer where the stack ends,
    // so the slot each pin occupies is derived from it and the largest is taken.
    // The rotation is what says which edge a pin is on, so it is what selects
    // the pins to measure.
    //
    // A coordinate that is not on a slot rounds outward, so the next slot clears
    // it, and one before the edge's origin cannot drag the stack backwards. The
    // tolerance absorbs the division's own error — 7.62 / 2.54 is 3.0000000000000004
    // and must be slot 3, not 4 — while staying a thousand times finer than the
    // nanometre KiCad stores a coordinate in.
    let slot_origin = if stacks_in_y { sheet_y } else { sheet_x };
    let slot_of = |coord: f64| -> usize {
        (((coord - slot_origin) / SHEET_PIN_SPACING_MM) - SLOT_EPSILON)
            .ceil()
            .max(0.0) as usize
    };
    //
    // Two kinds of pin cannot say where the stack ends, and neither may be
    // measured. A pin whose rotation names no edge — absent, or an angle KiCad
    // does not map — belongs to no edge, and one sitting on the opposite edge
    // would measure as this edge's far corner. A pin that names this edge but
    // lies past the end of it is the same problem from the other direction:
    // `edit_sheet` resizes a sheet without moving its pins, so shrinking one
    // strands them beyond the new corner, and measuring such a pin refuses
    // every later import onto an edge that holds no valid pin at all — a call
    // that used to work, turned into an error by the precision.
    //
    // Both reserve a slot instead. That pushes the stack outward, which is
    // always safe, without ever inventing an overflow. A well-formed file has
    // neither kind, so this changes nothing for one.
    let capacity = sheet_pin_edge_capacity(sheet_box, &side);
    let (span_start, span_end) = sheet_box
        .edge(&side)
        .map(|e| (e.span_start, e.span_end))
        .unwrap_or((slot_origin, slot_origin));

    // Two questions, and they are not the same one. *Where does the stack end?*
    // is answered only by the pins that are genuinely on this edge. *Which slots
    // must an imported pin avoid?* is answered by every pin that could occupy
    // one — and a bare count cannot answer it, because a count says how many
    // pins to step over, not which coordinates they are sitting on. An import of
    // several labels steps past the count and then writes straight onto the pin.
    // That was this tool's original defect and it survived one round of fixing it
    // for the pins that could be measured.
    //
    // A pin that cannot be attributed to this edge still contributes its
    // coordinate, and so does the point KiCad would clamp it to: a pin past the
    // end of the edge does not stay there, it is pulled back to the corner, and
    // on an edge whose length is an exact number of slots that corner *is* a
    // slot an import would otherwise use.
    let mut furthest = 0usize;
    let mut taken: BTreeSet<usize> = BTreeSet::new();
    // `f64::clamp` asserts `min <= max` and panics otherwise, and the span is
    // built as `origin` and `origin + size` — so a sheet with a negative size
    // inverts it. `edit_sheet` writes any size it is given, so that box is
    // reachable through this crate's own API, and a panic there takes the server
    // down instead of returning an error. Order the bounds and use min/max.
    let (span_lo, span_hi) = if span_start <= span_end {
        (span_start, span_end)
    } else {
        (span_end, span_start)
    };
    let block = |coord: f64, taken: &mut BTreeSet<usize>| {
        taken.insert(slot_of(coord));
        taken.insert(slot_of(coord.max(span_lo).min(span_hi)));
    };
    for pin in &sheet.pins {
        let coord = if stacks_in_y { pin.at.y } else { pin.at.x };
        match sheet_pin_side_for_rotation(pin.at.rotation) {
            Some(pin_side) if pin_side == side.as_str() => {
                let slot = slot_of(coord);
                if slot <= capacity {
                    furthest = furthest.max(slot);
                }
                block(coord, &mut taken);
            }
            // A pin the rotation puts on another edge shares no coordinate with
            // this one, so projecting it here would block a slot for nothing.
            Some(_) => {}
            None => block(coord, &mut taken),
        }
    }
    let filled_through = taken
        .iter()
        .copied()
        .filter(|s| *s <= capacity)
        .max()
        .unwrap_or(0)
        .max(furthest);
    let free_below = filled_through.saturating_sub(
        taken
            .iter()
            .filter(|s| **s >= 1 && **s <= filled_through)
            .count(),
    );

    // Plan the whole import before any of it is written. These positions are
    // generated here rather than supplied, so an overflow is not something the
    // caller can see coming — and a loop that wrote as it went would already
    // have committed the pins before the one that did not fit. Every generated
    // point goes through the same edge guard `add_sheet_pin` uses.
    let mut planned: Vec<(String, String, f64, f64)> = Vec::new();
    let mut planned_names: HashSet<String> = HashSet::new();
    let mut skipped_existing = Vec::new();
    let mut slot = furthest;
    for (name, shape) in label_names {
        if sheet.pin_by_name(&name).is_some() || planned_names.contains(&name) {
            skipped_existing.push(name);
            continue;
        }
        let pin_type = if ALLOWED_PIN_TYPES.contains(&shape.as_str()) {
            shape
        } else {
            "passive".to_string()
        };
        // Step over any slot something already stands on. The stack still
        // continues after the furthest pin on the edge rather than filling gaps
        // below it; this only refuses to write on top of what is there.
        slot += 1;
        while taken.contains(&slot) {
            slot += 1;
        }
        let offset = SHEET_PIN_SPACING_MM * slot as f64;
        let (pin_x, pin_y) = if stacks_in_y {
            (edge_x, sheet_y + offset)
        } else {
            (sheet_x + offset, edge_y)
        };
        if ensure_pin_is_on_sheet_edge(sheet_box, &sheet_name, &side, pin_x, pin_y).is_err() {
            return Ok(sheet_pin_edge_is_full(
                sheet_box,
                &sheet_name,
                &side,
                filled_through,
                free_below,
                &name,
            ));
        }
        planned_names.insert(name.clone());
        planned.push((name, pin_type, pin_x, pin_y));
    }

    let mut imported = Vec::new();
    for (name, pin_type, pin_x, pin_y) in planned {
        let mut pin = cse::SheetPin::new(name.as_str(), pin_type.as_str(), pin_x, pin_y);
        pin.at.rotation = Some(rotation);
        imported.push(pin.name.clone());
        sheet.add_pin(pin);
    }

    if !imported.is_empty() {
        if let Some(error) = commit_edited_sheet_item(
            &sch_path,
            &before,
            &parent,
            &sheet_uuid,
            "import_sheet_pins",
        )? {
            return Ok(error);
        }
    }

    // Read the side back off a pin that was actually saved, rather than echoing
    // the argument. An import that wrote nothing has no pin to read and reports
    // no side rather than asserting one.
    let written_side = match imported.first() {
        Some(name) => {
            let saved = read_back_sheet_pin(&sch_path, &sheet_name, name)?;
            sheet_pin_side_for_rotation(saved.at.rotation)
        }
        None => None,
    };

    Ok(CallToolResult::json(&json!({
        "sheet": sheet_name,
        "side": written_side,
        "imported_pins": imported,
        "skipped_existing": skipped_existing
    })))
}

pub(super) async fn handle_add_sheet_pin(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_name = match require_str(args, "pin_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_type = match require_str(args, "pin_type") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if let Err(e) = validate_pin_type(&pin_type) {
        return Ok(e);
    }
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    // Absent `side` keeps the behaviour every existing caller has: rotation 0,
    // and no opinion about where the position sits. The edge check below rides
    // on the argument, so nothing that used to be accepted starts being refused.
    let requested_side = opt_str(args, "side");
    let side = requested_side.unwrap_or("right").to_string();
    let rotation = match sheet_pin_rotation_for(&side) {
        Ok(r) => r,
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();
    let sheet_box = SheetBox::of(sheet);

    if sheet.pin_by_name(&pin_name).is_some() {
        return Ok(argument_refusal(
            "pin_name",
            format!("Sheet '{sheet_name}' already has a pin named '{pin_name}'"),
        ));
    }

    if requested_side.is_some() {
        if let Err(e) = ensure_pin_is_on_sheet_edge(sheet_box, &sheet_name, &side, x, y) {
            return Ok(e);
        }
    }

    let mut pin = cse::SheetPin::new(pin_name.as_str(), pin_type.as_str(), x, y);
    pin.at.rotation = Some(rotation);
    sheet.add_pin(pin);
    if let Some(error) =
        commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "add_sheet_pin")?
    {
        return Ok(error);
    }

    // Position and side come off the saved pin, not out of the arguments.
    let saved = read_back_sheet_pin(&sch_path, &sheet_name, &pin_name)?;
    Ok(CallToolResult::json(&json!({
        "added_pin": pin_name,
        "sheet": sheet_name,
        "pin_type": pin_type,
        "x": saved.at.x,
        "y": saved.at.y,
        "side": sheet_pin_side_for_rotation(saved.at.rotation)
    })))
}

pub(super) async fn handle_edit_sheet_pin(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_name = match require_str(args, "pin_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if let Some(pt) = opt_str(args, "pin_type") {
        if let Err(e) = validate_pin_type(pt) {
            return Ok(e);
        }
    }
    let requested_side = opt_str(args, "side").map(str::to_string);
    let requested_rotation = match requested_side.as_deref().map(sheet_pin_rotation_for) {
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => return Ok(e),
        None => None,
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();
    let sheet_box = SheetBox::of(sheet);
    let pin = match sheet.pin_by_name_mut(&pin_name) {
        Some(p) => p,
        None => {
            return Ok(argument_refusal(
                "pin_name",
                format!("Pin '{pin_name}' not found on sheet '{sheet_name}'"),
            ))
        }
    };

    // `requested` is what the caller asked to set, `changed` what actually
    // differs — the same split `edit_sheet` makes, and for the same reason: a
    // caller that re-asserts the state already there has made a legal request
    // that changed nothing, and the response has to be able to say so.
    let mut requested = Vec::new();
    let mut changed = Vec::new();
    if let Some(new_name) = opt_str(args, "new_name") {
        requested.push("name");
        pin.name = new_name.to_string();
        changed.push("name");
    }
    if let Some(pt) = opt_str(args, "pin_type") {
        requested.push("pin_type");
        pin.pin_type = pt.to_string();
        changed.push("pin_type");
    }
    if let (Some(x), Some(y)) = (opt_f64(args, "x"), opt_f64(args, "y")) {
        requested.push("position");
        pin.at.x = x;
        pin.at.y = y;
        changed.push("position");
        if requested_side.is_none() {
            if let Some(rotation) = rotation_for_moved_pin(sheet_box, x, y, pin.at.rotation) {
                pin.at.rotation = Some(rotation);
                changed.push("side");
            }
        }
    }
    // Checked against where the pin ends up, so `side` and `x`+`y` in one call
    // are judged together rather than against the position being replaced. The
    // edge still has to be a legal one for the pin's position even when the pin
    // is already on it, so the guard runs before the delta is taken.
    if let (Some(side), Some(rotation)) = (requested_side.as_deref(), requested_rotation) {
        requested.push("side");
        if let Err(e) =
            ensure_pin_is_on_sheet_edge(sheet_box, &sheet_name, side, pin.at.x, pin.at.y)
        {
            return Ok(e);
        }
        if pin.at.rotation != Some(rotation) {
            pin.at.rotation = Some(rotation);
            changed.push("side");
        }
    }

    // `new_name` may have just renamed it, so the read-back below has to look
    // for the name the pin carries now.
    let saved_name = pin.name.clone();

    if requested.is_empty() {
        return Ok(argument_refusal(
            "fields",
            "No fields to change — provide at least one of: new_name, pin_type, side, x+y",
        ));
    }

    // Nothing differs, so nothing is written: a commit here would reserialise
    // the sheet (#210) for a request that asked for the state already on disk.
    if !changed.is_empty() {
        if let Some(error) =
            commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "edit_sheet_pin")?
        {
            return Ok(error);
        }
    }

    // Reported off the saved pin rather than the in-memory one, for the same
    // reason as `add_sheet_pin`: the response has to describe the file.
    let saved = read_back_sheet_pin(&sch_path, &sheet_name, &saved_name)?;
    let summary = json!({
        "name": saved.name,
        "pin_type": saved.pin_type,
        "x": saved.at.x,
        "y": saved.at.y,
        "side": sheet_pin_side_for_rotation(saved.at.rotation)
    });

    Ok(CallToolResult::json(&json!({
        "edited_pin": pin_name,
        "sheet": sheet_name,
        "changed": !changed.is_empty(),
        "changed_fields": changed,
        "requested_fields": requested,
        "pin": summary
    })))
}

pub(super) async fn handle_delete_sheet_pin(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_name = match require_str(args, "pin_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();

    if !sheet.remove_pin(&pin_name) {
        return Ok(argument_refusal(
            "pin_name",
            format!("Pin '{pin_name}' not found on sheet '{sheet_name}'"),
        ));
    }
    if let Some(error) =
        commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "delete_sheet_pin")?
    {
        return Ok(error);
    }

    Ok(CallToolResult::json(&json!({
        "deleted_pin": pin_name,
        "sheet": sheet_name
    })))
}

pub(super) async fn handle_validate_sheet_pins(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let root_path = get_path(args, "schematic")?;

    if !root_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&root_path),
            format!("Schematic '{}' not found", root_path.display()),
        ));
    }

    let mut issues = Vec::new();
    let mut visited = HashSet::new();
    collect_pin_mismatches(&root_path, 0, &mut visited, &mut issues)?;

    Ok(CallToolResult::json(&json!({
        "issue_count": issues.len(),
        "issues": issues
    })))
}

fn collect_pin_mismatches(
    path: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    issues: &mut Vec<Value>,
) -> anyhow::Result<()> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if depth > MAX_HIERARCHY_DEPTH || !visited.insert(canon.clone()) {
        return Ok(());
    }

    let sch = match cse::Schematic::load(path) {
        Ok(s) => s,
        Err(_) => {
            visited.remove(&canon);
            return Ok(());
        }
    };
    let dir = parent_dir(path);

    for sheet in sch.sheets.iter() {
        let child_path = dir.join(sheet.file());
        // Check the parent geometry even if its child is unavailable. KiCad
        // relocates inconsistent pins on load and can silently join their nets.
        for pin in &sheet.pins {
            let (x, y) = pin.position();
            let side = sheet_pin_side_for_rotation(pin.at.rotation);
            let invalid = match side {
                Some(side) => {
                    ensure_pin_is_on_sheet_edge(SheetBox::of(sheet), sheet.name(), side, x, y)
                        .is_err()
                }
                None => true,
            };
            if invalid {
                let expected_edge = side.and_then(|side| SheetBox::of(sheet).edge(side));
                issues.push(json!({
                    "schematic": path.display().to_string(),
                    "sheet": sheet.name(),
                    "file": sheet.file(),
                    "pin": pin.name,
                    "kind": if side.is_some() { "pin_position_mismatch" } else { "invalid_pin_rotation" },
                    "stored_position": { "x": x, "y": y, "rotation": pin.at.rotation },
                    "expected_edge": expected_edge.map(|edge| json!({
                        "side": side,
                        "axis": edge.axis,
                        "coordinate": edge.coordinate,
                        "span_axis": edge.span_axis,
                        "span_start": edge.span_start,
                        "span_end": edge.span_end
                    })),
                    "error": "Stored sheet-pin position/rotation does not identify a valid point on its sheet edge; KiCad may relocate the pin and merge nets",
                    "recovery": "Choose the intended side and an on-edge position with edit_sheet_pin, then inspect the KiCad netlist before continuing; this validator does not repair pins"
                }));
            }
        }
        if !child_path.exists() {
            issues.push(json!({
                "sheet": sheet.name(),
                "file": sheet.file(),
                "error": "child file not found on disk"
            }));
            continue;
        }
        let child = cse::Schematic::load(&child_path)?;
        let label_names: HashSet<String> = child
            .hierarchical_labels
            .iter()
            .map(|l| l.text.clone())
            .collect();
        let pin_names: HashSet<String> = sheet.pins.iter().map(|p| p.name.clone()).collect();

        let labels_without_pins: Vec<&String> = label_names.difference(&pin_names).collect();
        let pins_without_labels: Vec<&String> = pin_names.difference(&label_names).collect();

        if !labels_without_pins.is_empty() || !pins_without_labels.is_empty() {
            issues.push(json!({
                "sheet": sheet.name(),
                "file": sheet.file(),
                "labels_without_pins": labels_without_pins,
                "pins_without_labels": pins_without_labels
            }));
        }

        collect_pin_mismatches(&child_path, depth + 1, visited, issues)?;
    }
    visited.remove(&canon);
    Ok(())
}
