//! Net/global/hierarchical labels: add, delete, move, rotate, offsets.

use super::common::stale_item;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::sch_label_rename::escape_name_slashes;
use crate::tools::{
    ToolContext, get_path, opt_f64, opt_str, require_array, require_f64, require_str,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    geometry::round6,
    parser::{SexpNode, parse_sexp},
    schematic::{parse_at, read_schematic},
    writer::{
        SexpEdit, apply_edits, direct_children_with_tag, find_balanced_block, find_block_starts,
        find_block_with_leading_whitespace, find_direct_child_blocks, read_consistent,
        write_atomic_if_unchanged,
    },
};
use serde_json::json;

pub(super) async fn handle_add_net_label(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let rotation = opt_f64(args, "rotation").unwrap_or(0.0);
    let label_type = opt_str(args, "label_type").unwrap_or("net_label");
    // KiCad cannot load a sheet whose label has a shape it does not know, and
    // indexes past its hierarchical label shapes drawing a flag shape.
    let shapes = crate::tools::sch_hierarchy::ALLOWED_PIN_TYPES;
    let shape = match &args["shape"] {
        serde_json::Value::Null => "input",
        given => match given.as_str().filter(|shape| shapes.contains(shape)) {
            Some(shape) => shape,
            None => {
                let reason = format!("{given} is not one of {}", shapes.join(", "));
                return Ok(crate::tools::invalid_arg("shape", &reason));
            }
        },
    };

    let (content, before_tree) = read_schematic(&sch_path)?;
    let mut sch = cse::Schematic::from_source(&sch_path, content)?;
    push_net_label(&mut sch, label_type, &net, shape, (x, y), rotation);
    sch.overwrite()?;

    let after_tree = match read_schematic(&sch_path) {
        Ok((_, written)) => written,
        Err(error) => {
            return Ok(crate::tools::mutation_outcome_uncertain(
                &sch_path,
                "add_schematic_net_label",
                format!("the sheet could not be read back: {error}"),
            ));
        }
    };
    let mut reply = json!({ "added_label": net, "type": label_type, "x": x, "y": y });
    let merged_nets = crate::tools::sch_connectivity::newly_merged_nets(&before_tree, &after_tree);
    if !merged_nets.is_empty() {
        reply["merged_nets"] = json!(merged_nets);
    }
    Ok(CallToolResult::json(&reply))
}

/// The `label_type`s `add_schematic_net_label` writes, in `LABEL_TAGS` order.
pub(crate) const LABEL_TYPES: [&str; 3] = ["net_label", "global_label", "hierarchical_label"];

/// Add one label to `sch` as `add_schematic_net_label` writes it; a
/// `label_type` it does not know is a plain label, and only a global or
/// hierarchical label takes `shape`.
pub(super) fn push_net_label(
    sch: &mut cse::Schematic,
    label_type: &str,
    net: &str,
    shape: &str,
    (x, y): (f64, f64),
    rotation: f64,
) {
    // set_rotation also writes the (effects … (justify …)) block. justify is
    // what turns the text away from the anchor, so a label created without one
    // renders backwards at 180°/270°, over whatever it points at.
    match label_type {
        "global_label" => {
            sch.add_global_label(net, shape, x, y);
            let idx = sch.global_labels.len() - 1;
            if let Some(gl) = sch.global_labels.get_mut(idx) {
                gl.set_rotation(rotation);
            }
        }
        "hierarchical_label" => {
            sch.add_hierarchical_label(net, shape, x, y);
            let idx = sch.hierarchical_labels.len() - 1;
            if let Some(hl) = sch.hierarchical_labels.get_mut(idx) {
                hl.set_rotation(rotation);
            }
        }
        _ => {
            let label = sch.add_label(net, x, y);
            label.set_rotation(rotation);
        }
    }
}

/// One entry of `batch_add_schematic_net_label`'s `labels`.
pub(super) struct LabelRequest<'a> {
    net: &'a str,
    x: f64,
    y: f64,
    rotation: f64,
    label_type: &'a str,
    shape: Option<&'a str>,
}

impl<'a> LabelRequest<'a> {
    /// `labels[index]`, or the refusal naming its field. Dispatch checks the
    /// schema first; a direct call gets the same answers here.
    fn parse(label: &'a serde_json::Value, index: usize) -> Result<Self, CallToolResult> {
        let refuse = |key: &str, reason: &str| {
            crate::tools::invalid_arg(&format!("labels[{index}].{key}"), reason)
        };
        let number = |key: &str| {
            label[key]
                .as_f64()
                .ok_or_else(|| refuse(key, "missing or not a number"))
        };
        let one_of = |key: &str, allowed: &[&str]| match &label[key] {
            serde_json::Value::Null => Ok(None),
            value => value
                .as_str()
                .filter(|v| allowed.contains(v))
                .map(Some)
                .ok_or_else(|| refuse(key, &format!("must be one of {}", allowed.join(", ")))),
        };
        let net = label["net"]
            .as_str()
            .ok_or_else(|| refuse("net", "missing or not a string"))?;
        let (x, y) = (number("x")?, number("y")?);
        let rotation = match label["rotation"] {
            serde_json::Value::Null => 0.0,
            _ => number("rotation")?,
        };
        let label_type = one_of("label_type", &LABEL_TYPES)?.unwrap_or("net_label");
        let shape = one_of("shape", crate::tools::sch_hierarchy::ALLOWED_PIN_TYPES)?;
        // KiCad's format gives a plain label no shape, so one would be dropped.
        if label_type == "net_label" && shape.is_some() {
            return Err(refuse(
                "shape",
                "a net_label has no shape; only a global or hierarchical label takes one",
            ));
        }
        Ok(Self {
            net,
            x,
            y,
            rotation,
            label_type,
            shape,
        })
    }
}

/// A label as a written file holds it.
pub(super) struct PlacedLabel {
    label_type: &'static str,
    net: String,
    x: f64,
    y: f64,
    rotation: f64,
    shape: Option<String>,
    uuid: Option<String>,
}

impl PlacedLabel {
    fn is(&self, label_type: &str, net: &str, at: (f64, f64, f64), shape: Option<&str>) -> bool {
        self.label_type == label_type
            && self.net == net
            && same_point(self.x, at.0)
            && same_point(self.y, at.1)
            && same_point(self.rotation, at.2)
            && self.shape.as_deref() == shape
    }

    fn answers(&self, request: &LabelRequest) -> bool {
        let shape = (request.label_type != "net_label").then(|| request.shape.unwrap_or("input"));
        self.is(
            request.label_type,
            request.net,
            (request.x, request.y, request.rotation),
            shape,
        )
    }
}

/// Every label on the sheet `tree`.
pub(super) fn placed_labels(tree: &copperpour_sexp::parser::SexpNode) -> Vec<PlacedLabel> {
    let mut labels = Vec::new();
    for (tag, label_type) in LABEL_TAGS.into_iter().zip(LABEL_TYPES) {
        for node in tree.find_all(tag) {
            let (x, y, rotation) = parse_at(node).unwrap_or((0.0, 0.0, 0.0));
            labels.push(PlacedLabel {
                label_type,
                net: node
                    .get(1)
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_owned(),
                x,
                y,
                rotation,
                shape: node.find_str("shape").map(str::to_owned),
                uuid: node.find_str("uuid").map(str::to_owned),
            });
        }
    }
    labels
}

/// What `after` gained over `before`, one entry per request in its order,
/// when that is exactly `requests` and every label `before` held is still
/// there unchanged; `None` otherwise.
pub(super) fn added_labels(
    before: &[PlacedLabel],
    after: &[PlacedLabel],
    requests: &[LabelRequest],
) -> Option<Vec<serde_json::Value>> {
    let mut pool: Vec<&PlacedLabel> = after.iter().collect();
    for old in before {
        let at = (old.x, old.y, old.rotation);
        let same = |l: &PlacedLabel| l.is(old.label_type, &old.net, at, old.shape.as_deref());
        // An old label without a uuid takes one without a uuid first, so a
        // new label just like it keeps its own uuid in `added`.
        let i = match old.uuid {
            Some(_) => pool.iter().position(|l| same(l) && l.uuid == old.uuid),
            None => pool
                .iter()
                .position(|l| same(l) && l.uuid.is_none())
                .or_else(|| pool.iter().position(|l| same(l))),
        }?;
        pool.swap_remove(i);
    }
    let added = requests
        .iter()
        .map(|request| {
            let label = pool.swap_remove(pool.iter().position(|l| l.answers(request))?);
            Some(json!({
                "net": label.net,
                "label_type": label.label_type,
                "shape": label.shape,
                "x": label.x,
                "y": label.y,
                "rotation": label.rotation,
                "uuid": label.uuid
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    pool.is_empty().then_some(added)
}

pub(crate) async fn handle_batch_add_schematic_net_label(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "batch_add_schematic_net_label";
    let sch_path = get_path(args, "schematic")?;
    let labels = match require_array(args, "labels") {
        Ok(a) => a,
        Err(e) => return Ok(e),
    };
    // Check every label before touching the file, as batch_add_wire does, so
    // a malformed batch changes nothing.
    let mut requests = Vec::with_capacity(labels.len());
    for (index, label) in labels.iter().enumerate() {
        match LabelRequest::parse(label, index) {
            Ok(request) => requests.push(request),
            Err(refusal) => return Ok(refusal),
        }
    }

    let (content, tree) = read_schematic(&sch_path)?;
    if requests.is_empty() {
        return Ok(CallToolResult::json(
            &json!({ "added_count": 0, "added": [] }),
        ));
    }
    let before = placed_labels(&tree);
    let mut sch = cse::Schematic::from_source(&sch_path, content)?;
    for request in &requests {
        let shape = request.shape.unwrap_or("input");
        let at = (request.x, request.y);
        push_net_label(
            &mut sch,
            request.label_type,
            request.net,
            shape,
            at,
            request.rotation,
        );
    }
    #[cfg(test)]
    crate::tools::write_hook::run(&sch_path);
    // Revision-checked against `content`: a save in between refuses the write.
    if let Err(error) = sch.overwrite() {
        if let Some(refusal) = crate::tools::unwritten_schematic_refusal(OPERATION, &error) {
            return Ok(refusal);
        }
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            OPERATION,
            format!("schematic persistence failed: {error}"),
        ));
    }

    let uncertain =
        |reason: String| crate::tools::mutation_outcome_uncertain(&sch_path, OPERATION, reason);
    let written = match read_schematic(&sch_path) {
        Ok((_, written)) => written,
        Err(error) => {
            return Ok(uncertain(format!(
                "the sheet could not be read back: {error}"
            )));
        }
    };
    let Some(added) = added_labels(&before, &placed_labels(&written), &requests) else {
        return Ok(uncertain(
            "the written file does not hold exactly the requested labels beside the ones it had"
                .to_owned(),
        ));
    };
    let mut reply = json!({
        "added_count": added.len(),
        "added": added
    });
    let merged_nets = crate::tools::sch_connectivity::newly_merged_nets(&tree, &written);
    if !merged_nets.is_empty() {
        reply["merged_nets"] = json!(merged_nets);
    }
    Ok(CallToolResult::json(&reply))
}

pub(super) async fn handle_delete_net_label(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let target_x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let target_y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();

    let labels = find_label_blocks(&content);
    let named: Vec<&LabelBlock> = labels.iter().filter(|l| l.net == net).collect();

    if named.is_empty() {
        return Ok(stale_item(
            format!("label '{net}' at ({target_x}, {target_y})"),
            format!("No label named '{}' in this schematic", net),
        ));
    }

    // Exact position match. Deleting the *nearest* label instead would silently
    // remove a same-named label elsewhere on the sheet — same-named labels are
    // how KiCAD joins nets, so they are the normal case, not an edge case.
    let matched: Vec<&&LabelBlock> = named
        .iter()
        .filter(|l| same_point(l.x, target_x) && same_point(l.y, target_y))
        .collect();

    let label = match matched.as_slice() {
        [one] => **one,
        [] => {
            let positions: Vec<String> = named
                .iter()
                .map(|l| format!("{} at ({}, {})", l.kind, l.x, l.y))
                .collect();
            return Ok(stale_item(
                format!("label '{net}' at ({target_x}, {target_y})"),
                format!(
                    "No label '{}' at ({}, {}). Found {} label(s) named '{}': {}",
                    net,
                    target_x,
                    target_y,
                    named.len(),
                    net,
                    positions.join("; ")
                ),
            ));
        }
        _ => {
            // Not ambiguous_target: this tool takes no uuid to choose by.
            let message = format!(
                "{} labels named '{}' share position ({}, {}) — delete by uuid is not \
                 supported yet; remove the duplicates in eeschema",
                matched.len(),
                net,
                target_x,
                target_y
            );
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "delete_schematic_net_label".to_string(),
                    reasons: vec![message.clone()],
                },
                message,
            ));
        }
    };

    let (del_start, del_end) = find_block_with_leading_whitespace(&content, label.start)
        .ok_or_else(|| anyhow::anyhow!("Cannot parse label block"))?;

    let kind = label.kind;
    let edits = vec![SexpEdit::delete(del_start, del_end)];
    let new_content = apply_edits(content, edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::json(&json!({
        "deleted_label": net,
        "type": kind,
        "at": { "x": target_x, "y": target_y }
    })))
}

/// One label block located in the raw file text.
pub(super) struct LabelBlock {
    /// Byte offset of the block's opening paren.
    start: usize,
    /// Byte offset just past the block's closing paren.
    end: usize,
    /// S-expression tag: `label`, `global_label`, or `hierarchical_label`.
    kind: &'static str,
    net: String,
    x: f64,
    y: f64,
    /// The label's own `(uuid …)`.
    uuid: Option<String>,
}

/// KiCAD's three label tags. `label` is the plain net label — the type
/// `add_schematic_net_label` writes by default. (`net_label` is this codebase's
/// internal name for it and never appears in a .kicad_sch.)
pub(crate) const LABEL_TAGS: [&str; 3] = ["label", "global_label", "hierarchical_label"];

/// Locate every label block in `content` by scanning forward for the label tags
/// and parsing each block, rather than searching for a name string and walking
/// backwards — a quoted net name also appears in symbol properties, pin names,
/// and sheet pins, and walking back from one of those lands on an unrelated
/// block.
pub(super) fn find_label_blocks(content: &str) -> Vec<LabelBlock> {
    let mut out = Vec::new();
    for kind in LABEL_TAGS {
        for start in find_block_starts(content, kind) {
            let Some((bs, be)) = find_balanced_block(content, start) else {
                continue;
            };
            let Ok(node) = parse_sexp(&content[bs..be]) else {
                continue;
            };
            // (label "NAME" (at X Y ROT) …) — the name is the first argument,
            // and (at) is a direct child, so a nested (at) on a global label's
            // intersheet-refs property can't be mistaken for the anchor.
            let Some(net) = node.get(1).and_then(|n| n.as_str()) else {
                continue;
            };
            let Some((x, y, _)) = parse_at(&node) else {
                continue;
            };
            out.push(LabelBlock {
                start: bs,
                end: be,
                kind,
                net: net.to_string(),
                x,
                y,
                uuid: node.find_str("uuid").map(str::to_string),
            });
        }
    }
    out
}

/// Compare schematic coordinates. KiCAD stores mm to 4 decimals, so this is an
/// exact match in practice while tolerating float round-trip noise.
pub(crate) fn same_point(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

pub(super) async fn handle_rotate_label(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let target = match LabelRef::parse(args, "") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let rotation = match require_f64(args, "rotation") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let turn = match turn_label(&content, &target, rotation)? {
        Ok(turn) => turn,
        Err(refusal) => return Ok(refusal.into_result(None)),
    };
    let new_content = apply_edits(content, turn.edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::json(&turn.reply))
}

/// One label turned as `rotate_schematic_label` turns it.
pub(super) struct LabelTurn {
    /// Byte offset of the label's block in the text it was found in.
    start: usize,
    edits: Vec<SexpEdit>,
    /// What `rotate_schematic_label` answers.
    reply: serde_json::Value,
}

/// How a rotate names its label: by `uuid` alone, or by `net` with `x` and
/// `y`, as `rename_schematic_net_label` names one label.
pub(super) enum LabelRef<'a> {
    Uuid(&'a str),
    At { net: &'a str, x: f64, y: f64 },
}

impl<'a> LabelRef<'a> {
    /// The label `args` names, or the refusal naming its field, worded as
    /// `rename_schematic_net_label` words it. `item` prefixes the field: empty
    /// for `rotate_schematic_label`, `labels[1].` for a batch item.
    fn parse(args: &'a serde_json::Value, item: &str) -> Result<Self, CallToolResult> {
        let refuse =
            |key: &str, reason: &str| crate::tools::invalid_arg(&format!("{item}{key}"), reason);
        let given = |key: &str| !args[key].is_null();
        if let Some(uuid) = opt_str(args, "uuid") {
            if ["net", "x", "y"].iter().any(|key| given(key)) {
                return Err(refuse(
                    "uuid",
                    "is given alone; net with x and y chooses the label instead",
                ));
            }
            return Ok(Self::Uuid(uuid));
        }
        let net = require_str(args, "net")
            .map_err(|_| refuse("net", "give uuid, or net with x and y"))?;
        if !given("x") && !given("y") {
            return Err(refuse("net", "goes with x and y"));
        }
        let number = |key: &str| {
            args[key]
                .as_f64()
                .ok_or_else(|| refuse(key, "missing or not a number"))
        };
        Ok(Self::At {
            net,
            x: number("x")?,
            y: number("y")?,
        })
    }
}

/// A label `turn_label` could not uniquely select.
pub(super) struct LabelRefusal {
    target: String,
    message: String,
    candidates: Option<Vec<String>>,
}

impl LabelRefusal {
    fn into_result(self, batch_index: Option<usize>) -> CallToolResult {
        let message = match batch_index {
            Some(i) => format!("labels[{i}]: {}. No label was rotated.", self.message),
            None => self.message,
        };
        match self.candidates {
            Some(candidates) => CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: self.target,
                    candidates,
                },
                message,
            ),
            None => stale_item(self.target, message),
        }
    }
}

/// The edits that turn the label `target` names in `content` to `rotation`,
/// or why it could not be uniquely selected.
pub(super) fn turn_label(
    content: &str,
    target: &LabelRef,
    rotation: f64,
) -> anyhow::Result<Result<LabelTurn, LabelRefusal>> {
    let labels = find_label_blocks(content);
    let (label, x, y) = match *target {
        LabelRef::Uuid(uuid) => {
            let Some(label) = labels.iter().find(|l| l.uuid.as_deref() == Some(uuid)) else {
                return Ok(Err(LabelRefusal {
                    target: format!("label {uuid}"),
                    message: format!("No label with uuid '{uuid}' in this schematic"),
                    candidates: None,
                }));
            };
            (label, label.x, label.y)
        }
        LabelRef::At { net, x, y } => {
            let named: Vec<&LabelBlock> = labels.iter().filter(|l| l.net == net).collect();
            let here: Vec<_> = named
                .iter()
                .copied()
                .filter(|l| same_point(l.x, x) && same_point(l.y, y))
                .collect();
            let Some(&label) = here.first() else {
                let positions: Vec<String> = named
                    .iter()
                    .map(|l| format!("{} at ({}, {})", l.kind, l.x, l.y))
                    .collect();
                return Ok(Err(LabelRefusal {
                    target: format!("label '{net}' at ({x}, {y})"),
                    message: if positions.is_empty() {
                        format!("No label named '{}' in this schematic", net)
                    } else {
                        format!(
                            "No label '{}' at ({}, {}). Found: {}",
                            net,
                            x,
                            y,
                            positions.join("; ")
                        )
                    },
                    candidates: None,
                }));
            };
            if here.len() > 1 {
                return Ok(Err(LabelRefusal {
                    target: format!("label '{net}' at ({x}, {y})"),
                    message: format!(
                        "{} labels named '{net}' share ({x}, {y}); choose the label by uuid",
                        here.len()
                    ),
                    candidates: Some(here.iter().filter_map(|l| l.uuid.clone()).collect()),
                }));
            }
            (label, x, y)
        }
    };
    let net = label.net.as_str();

    let (block_start, block_end) = find_balanced_block(content, label.start)
        .ok_or_else(|| anyhow::anyhow!("Cannot parse label block"))?;
    let block = &content[block_start..block_end];
    // The label's own children, never a text match: the name, or a global
    // label's Intersheetrefs field, can hold `(at `, `(justify ` or `(uuid`
    // too, and editing that text renames the label and leaves it unturned
    // (#94).
    let child = |source: &str, parent: &str, tag: &str| {
        copperpour_sexp::writer::direct_children_with_tag(source, parent, tag)
            .into_iter()
            .next()
    };

    let mut edits = Vec::new();

    // 1. The (at X Y ROT) anchor.
    let (at_start, at_end) =
        child(block, label.kind, "at").ok_or_else(|| anyhow::anyhow!("No (at) in label block"))?;
    edits.push(SexpEdit::replace(
        block_start + at_start,
        block_start + at_end,
        format!("(at {x} {y} {rotation})"),
    ));

    // 2. The justify, which is what actually turns the text — rotating the
    //    anchor alone leaves the text running back over whatever the label
    //    points at. Plain labels also carry `bottom` to lift text off the wire.
    let plain = label.kind == "label";
    let justify = copperpour_sexp::schematic::label_justify(rotation);
    let justify_sexp = if plain {
        format!("(justify {justify} bottom)")
    } else {
        format!("(justify {justify})")
    };

    let effects = child(block, label.kind, "effects");
    let old_justify = effects.and_then(|(e_start, e_end)| {
        child(&block[e_start..e_end], "effects", "justify")
            .map(|(j_start, j_end)| (e_start + j_start, e_start + j_end))
    });
    if let Some((j_start, j_end)) = old_justify {
        // Replace the existing justify in place.
        edits.push(SexpEdit::replace(
            block_start + j_start,
            block_start + j_end,
            justify_sexp,
        ));
    } else if let Some((_, e_end)) = effects {
        // An effects block with no justify — add one just inside it.
        edits.push(SexpEdit::insert(
            block_start + e_end - 1,
            format!(" {justify_sexp}"),
        ));
    } else {
        // No effects at all — the shape add_schematic_net_label used to write.
        // Insert a complete block where eeschema puts it: before the uuid,
        // matching that line's indentation.
        let insert_at = child(block, label.kind, "uuid")
            .map(|(start, _)| block_start + start)
            .unwrap_or(block_end - 1);
        let line_start = content[..insert_at]
            .rfind('\n')
            .map(|p| p + 1)
            .unwrap_or(insert_at);
        let indent: String = content[line_start..insert_at]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        edits.push(SexpEdit::insert(
            insert_at,
            copperpour_sexp::writer::as_written_into(
                &format!("(effects (font (size 1.27 1.27)) {justify_sexp})\n{indent}"),
                content,
            ),
        ));
    }

    Ok(Ok(LabelTurn {
        start: label.start,
        edits,
        reply: json!({
            "rotated_label": net,
            "type": label.kind,
            "rotation": rotation,
            "justify": justify
        }),
    }))
}

pub(crate) async fn handle_move_schematic_label(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let coordinate = |key| {
        let rounded = copperpour_sexp::schematic::schematic_resolution(require_f64(args, key)?);
        if rounded.abs() > MAX_LABEL_COORDINATE_MM {
            return Err(crate::tools::invalid_arg(
                key,
                "position is outside KiCad's schematic coordinate range",
            ));
        }
        Ok(rounded)
    };
    let plan = || {
        Ok((
            require_str(args, "uuid")?,
            coordinate("x")?,
            coordinate("y")?,
        ))
    };
    let (uuid, x, y) = match plan() {
        Ok(plan) => plan,
        Err(error) => return Ok(error),
    };
    let (source, tree) = read_schematic(&sch_path)?;
    let target = format!("label {uuid}");
    let stale = || {
        stale_item(
            &target,
            format!("No usable label with UUID '{uuid}' in this schematic"),
        )
    };
    if tree.head() != Some("kicad_sch") {
        return Ok(stale());
    }
    // KiCad's UUID registry includes nested items such as symbol pins.
    let mut candidates = Vec::new();
    label_uuid_owners(&tree, uuid, &mut candidates);
    if candidates.len() > 1 {
        return Ok(LabelRefusal {
            target,
            message: format!("UUID '{uuid}' is shared by multiple schematic items"),
            candidates: Some(candidates),
        }
        .into_result(None));
    }
    let Some((node, kind, (start, end))) = find_direct_child_blocks(&source, "kicad_sch")
        .into_iter()
        .find_map(|range @ (start, end)| {
            let node = parse_sexp(&source[start..end]).ok()?;
            let kind = LABEL_TAGS
                .into_iter()
                .find(|&tag| node.head() == Some(tag))?;
            node.find_str("uuid")
                .is_some_and(|saved| same_label_uuid(saved, uuid))
                .then_some((node, kind, range))
        })
    else {
        return Ok(stale());
    };
    if node.find_all("uuid").len() != 1 {
        return Ok(stale_item(
            &target,
            "The saved label has more than one UUID record",
        ));
    }
    if node.find_all("at").len() != 1 {
        return Ok(stale_item(
            &target,
            "The saved label does not have exactly one anchor",
        ));
    }
    let Some((old_x, old_y, _)) = parse_at(&node) else {
        return Ok(stale());
    };
    let moved = (old_x, old_y) != (x, y);
    let (saved_x, saved_y) = if moved {
        let (dx, dy) = (x - old_x, y - old_y);
        let block = &source[start..end];
        let mut edits = label_offset_edits(block, (0, block.len()), kind, dx, dy)?;
        // Legacy global labels store their intersheet reference as (iref X Y).
        for (start, end) in direct_children_with_tag(block, kind, "iref") {
            edits.push(offset_position(&block[start..end], "iref", start, dx, dy)?);
        }
        // The first edit is the separately checked anchor. A field can still
        // leave KiCad's range when the anchor is in range.
        for edit in edits.iter().skip(1) {
            let at = parse_sexp(&edit.replacement)?;
            for (index, axis) in [(1, "x"), (2, "y")] {
                if !at
                    .get_f64(index)
                    .is_some_and(|value| value.abs() <= MAX_LABEL_COORDINATE_MM)
                {
                    return Ok(crate::tools::invalid_arg(
                        axis,
                        "the destination would move a label field outside KiCad's coordinate range",
                    ));
                }
            }
        }
        let changed_count = edits.len();
        let changed = apply_edits(block.to_owned(), edits);
        let written = parse_sexp(&changed)?;
        let Some((saved_x, saved_y, _)) = parse_at(&written).filter(|p| (p.0, p.1) == (x, y))
        else {
            return Ok(stale_item(
                &target,
                "Cannot place the saved label at the requested position",
            ));
        };
        let field_positions: usize = node
            .find_all("property")
            .iter()
            .map(|p| p.find_all("at").len())
            .sum();
        let positions = 1 + node.find_all("iref").len() + field_positions;
        if changed_count != positions {
            return Ok(stale_item(
                &target,
                "Cannot carry all saved label field positions",
            ));
        }
        let next = apply_edits(source.clone(), vec![SexpEdit::replace(start, end, changed)]);
        // The writer verifies these exact bytes under the document lock.
        write_atomic_if_unchanged(&sch_path, &source, &next)?;
        (saved_x, saved_y)
    } else {
        (old_x, old_y)
    };
    Ok(CallToolResult::json(&json!({
        "uuid": node.find_str("uuid"),
        "moved": moved,
        "x": saved_x,
        "y": saved_y,
    })))
}

// `parseInternalUnits` in KiCad clamps to INT_MAX * 0.7071 before rounding
// to the nearest 0.0001 mm.
pub(super) const MAX_LABEL_COORDINATE_MM: f64 = 151_848.568_7;

pub(super) fn same_label_uuid(left: &str, right: &str) -> bool {
    fn kiid(id: &str) -> Option<uuid::Uuid> {
        // KiCad's KIID constructor zero-extends legacy hex timestamps.
        if id.len() <= 8 {
            return u32::from_str_radix(id, 16)
                .ok()
                .filter(|_| id.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .map(|stamp| uuid::Uuid::from_u128(stamp.into()));
        }
        // Boost also accepts braces around the simple (unhyphenated) form.
        let bare = id.strip_prefix('{').and_then(|id| id.strip_suffix('}'));
        let digits = bare.unwrap_or(id);
        match digits.len() {
            32 | 36 => uuid::Uuid::parse_str(digits).ok(),
            _ => None,
        }
    }
    match (kiid(left), kiid(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

pub(super) fn label_uuid_owners(node: &SexpNode, uuid: &str, owners: &mut Vec<String>) {
    for child in node.children().unwrap_or_default() {
        if child.head() == Some("uuid")
            && child
                .get(1)
                .and_then(SexpNode::as_str)
                .is_some_and(|saved| same_label_uuid(saved, uuid))
        {
            owners.push(node.head().unwrap_or("item").to_owned());
        }
        label_uuid_owners(child, uuid, owners);
    }
}

pub(super) async fn handle_move_labels_by_offset(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let dx = match require_f64(args, "dx") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let dy = match require_f64(args, "dy") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let labels = find_label_blocks(&content);
    let escaped_net = escape_name_slashes(&net);
    let matching: Vec<&LabelBlock> = labels
        .iter()
        .filter(|label| escape_name_slashes(&label.net) == escaped_net)
        .collect();
    if matching.is_empty() {
        return Ok(stale_item(
            format!("label '{net}'"),
            format!("No label named '{}' in this schematic", net),
        ));
    }

    let mut edits = Vec::new();
    for label in &matching {
        edits.extend(label_offset_edits(
            &content,
            (label.start, label.end),
            label.kind,
            dx,
            dy,
        )?);
    }

    let targets: Vec<(f64, f64)> = matching
        .iter()
        .map(|l| (round6(l.x + dx), round6(l.y + dy)))
        .collect();
    let new_content = apply_edits(content, edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    if !labels_landed(&read_consistent(&sch_path)?, &net, &targets) {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            "move_labels_by_offset",
            format!("the written file does not hold every '{net}' label at its moved anchor"),
        ));
    }
    Ok(CallToolResult::json(
        &json!({ "moved_labels": targets.len(), "net": net }),
    ))
}

/// Whether `content` holds exactly one `net` label at each of `targets`, and
/// no other label of that name.
pub(super) fn labels_landed(content: &str, net: &str, targets: &[(f64, f64)]) -> bool {
    let escaped_net = escape_name_slashes(net);
    let mut missing = targets.to_vec();
    for label in find_label_blocks(content)
        .iter()
        .filter(|label| escape_name_slashes(&label.net) == escaped_net)
    {
        let Some(i) = missing
            .iter()
            .position(|&(x, y)| same_point(label.x, x) && same_point(label.y, y))
        else {
            return false;
        };
        missing.swap_remove(i);
    }
    missing.is_empty()
}

/// Edits that move one label block by `(dx, dy)`: its anchor and each field's
/// position, as KiCad's own move does. Only direct children are edited, so a
/// label or field value that reads `(at …)` is left alone (#803).
pub(super) fn label_offset_edits(
    content: &str,
    (block_start, block_end): (usize, usize),
    kind: &str,
    dx: f64,
    dy: f64,
) -> anyhow::Result<Vec<SexpEdit>> {
    let block = &content[block_start..block_end];
    let mut ats = direct_children_with_tag(block, kind, "at");
    for (start, end) in direct_children_with_tag(block, kind, "property") {
        let fields = direct_children_with_tag(&block[start..end], "property", "at");
        ats.extend(fields.into_iter().map(|(s, e)| (start + s, start + e)));
    }
    ats.into_iter()
        .map(|(start, end)| offset_position(&block[start..end], "at", block_start + start, dx, dy))
        .collect()
}

/// Move a coordinate block, found at byte `offset` of the file, by
/// `(dx, dy)`, keeping any rotation after the coordinates.
pub(super) fn offset_position(
    at: &str,
    tag: &str,
    offset: usize,
    dx: f64,
    dy: f64,
) -> anyhow::Result<SexpEdit> {
    let malformed = || anyhow::anyhow!("Malformed {at}");
    let body = at
        .strip_prefix('(')
        .and_then(|s| s.strip_prefix(tag))
        .and_then(|s| s.strip_suffix(')'))
        .ok_or_else(malformed)?;
    let mut parts = body.split_whitespace();
    let mut coord = || parts.next().and_then(|s| s.parse::<f64>().ok());
    let (Some(x), Some(y)) = (coord(), coord()) else {
        return Err(malformed());
    };
    let mut tokens = vec![round6(x + dx).to_string(), round6(y + dy).to_string()];
    tokens.extend(parts.map(str::to_owned));
    let moved = format!("({tag} {})", tokens.join(" "));
    Ok(SexpEdit::replace(offset, offset + at.len(), moved))
}

pub(super) async fn handle_batch_rotate_labels(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let labels = match require_array(args, "labels") {
        Ok(a) => a.clone(),
        Err(e) => return Ok(e),
    };
    // A label missing `rotation` used to be counted as rotated and left as it
    // was (#724). Check every label before touching the file, as
    // batch_add_junction does, so a malformed batch changes nothing.
    let mut targets = Vec::with_capacity(labels.len());
    for (i, label) in labels.iter().enumerate() {
        let target = match LabelRef::parse(label, &format!("labels[{i}].")) {
            Ok(target) => target,
            Err(e) => return Ok(e),
        };
        let Some(rotation) = label["rotation"].as_f64() else {
            return Ok(crate::tools::invalid_arg(
                &format!("labels[{i}].rotation"),
                "missing or not a number",
            ));
        };
        targets.push((target, rotation));
    }
    if labels.is_empty() {
        return Ok(CallToolResult::json(&json!({ "rotated": 0 })));
    }
    // One read and one write: an unresolved label refuses the whole batch.
    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let mut edits = Vec::new();
    let mut turned: Vec<usize> = Vec::new();
    for (i, (target, rotation)) in targets.iter().enumerate() {
        let turn = match turn_label(&content, target, *rotation)? {
            Ok(turn) => turn,
            Err(refusal) => return Ok(refusal.into_result(Some(i))),
        };
        // Two items for one label would write over each other.
        if let Some(first) = turned.iter().position(|&start| start == turn.start) {
            return Ok(crate::tools::invalid_arg(
                &format!("labels[{i}]"),
                format!("names the same label as labels[{first}]"),
            ));
        }
        turned.push(turn.start);
        edits.extend(turn.edits);
    }
    let new_content = apply_edits(content, edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::json(&json!({ "rotated": labels.len() })))
}

#[cfg(test)]
mod batch_net_label_tests;
#[cfg(test)]
mod label_tests;
