//! `plan_routed_board_import`: take the copper a board routed elsewhere adds,
//! and grade it as a plan for `apply_copper`.
//!
//! The routed board is a `.kicad_pcb` some other program wrote. Nothing it, or
//! the program, says of itself is evidence: the file is compared with the board
//! KiCad holds ([`routed_board::compare`]), and only a file that is that board
//! plus straight tracks and vias goes on. Its new copper then takes the checks
//! `apply_copper` makes, and kicad-cli's DRC runs on two copies of the board
//! KiCad holds, without and with that copper, under the board's own project and
//! never the routed file's, which its router may have loosened to match.
//!
//! What the two reports differ in is what the copper does. A new error refuses
//! the plan, and so does a net with more missing connections between items the
//! board already had, as when the copper cuts through its zone. Everything else
//! is reported: `success` is true only when each net with new copper is connected and at its
//! class sizes, and no check that could have said otherwise was left out.
//!
//! The plan is kept with `apply_copper`'s dry runs, bound to the whole board
//! and its rules, and `apply_copper` applies it by its revision.

use super::*;
use crate::tools::extension_is;
use crate::tools::netclass_pattern::{NetclassPattern, pcb_diff_pair_peer};
use copperpour_routing::routed_board::{self, Comparison, Unreadable};
use kiapi::board::types::PadStack;
use kiapi::common::project::NetClassBoardSettings;
use kiapi::common::types::Distance;
use serde::Serialize;
use std::collections::HashSet;

const TOOL: &str = "plan_routed_board_import";

/// How many reasons, nets or findings a list spells out.
const LISTED: usize = 50;

/// The checks that new copper can fail; a clean report without one of them
/// proves nothing about it, and neither does one it fails as a warning.
/// `unconnected_items` is read apart from these. Checks KiCad ignores in a new
/// project are left out, or no import could be proven, and so are those of how
/// zone fill looks.
const COPPER_CHECKS: [&str; 27] = [
    "annular_width",
    "assertion_failure",
    "clearance",
    "connection_width",
    "copper_edge_clearance",
    "creepage",
    "diff_pair_gap_out_of_range",
    "diff_pair_uncoupled_length_too_long",
    "drill_out_of_range",
    "hole_aspect_ratio",
    "hole_clearance",
    "hole_to_hole",
    "holes_co_located",
    "items_not_allowed",
    "length_out_of_range",
    "microvia_drill_out_of_range",
    "microvia_stack_depth",
    "shorting_items",
    "skew_out_of_range",
    "solder_mask_bridge",
    "starved_thermal",
    "too_many_vias",
    "track_angle",
    "track_segment_length",
    "track_width",
    "tracks_crossing",
    "via_diameter",
];

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "plan_routed_board_import",
        "Take the new copper of a board routed outside Copperpour, by a script or another \
         router, and grade it as a plan for the board KiCad holds open. Never changes or saves \
         the board: apply the plan with apply_copper (dry_run=false, the returned plan_revision \
         as expected_plan_revision, tracks, arcs, vias and remove omitted), one undo step. The \
         routed file is compared with KiCad's board by geometry, ignoring UUIDs, locks and zone fills, and is \
         refused as plan_blocked unless it is that board plus straight tracks and vias: when it \
         lacks copper the board has, when a footprint, pad net, zone, rule area, outline, copper \
         drawing or copper layer differs, or when new copper is an arc or has its own filling, \
         capping, tenting or mask opening. The new copper is tested against the board's copper \
         and against itself, and kicad-cli's DRC runs on copies of the board without and with \
         it, under the board's saved project, never the routed file's, with zones refilled. \
         Refused as plan_blocked with the evidence: copper of two nets that touches, a new DRC \
         error, a net the new copper cuts apart, no saved .kicad_pro, \
         or net sizes in KiCad that differ from it. success is true only when each net with new \
         copper is connected and at its net class sizes and nothing is listed in unproven; \
         otherwise the plan can still be applied, and nets says which net is open and narrowed \
         which copper is below its class. stale_target when the board, its net classes or the \
         project's saved rules or text variables change while it is graded, or before the apply. KiCad does not \
         tell of other Board Setup changes until they are saved, so save them first. Refill the zones afterwards when \
         zone_refill_required is true.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path of the .kicad_pcb KiCad holds open" },
                "routed_board_path": {
                    "type": "string",
                    "description": "The .kicad_pcb the router wrote, a copy of that board with tracks and vias added. Read only"
                },
                "skip_creepage": {
                    "type": "boolean",
                    "default": false,
                    "description": "Check without the project's creepage constraints (KiCad checks creepage single-threaded over every net pair: minutes to hours on a large board). Every other rule still applies; a constraint left out is listed in unproven"
                }
            },
            "required": ["board", "routed_board_path"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_plan_routed_board_import(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

/// The routed board's new copper, checked against the board KiCad holds.
struct Import {
    comparison: Comparison,
    request: Request,
    plan: Plan,
    /// The plan's revision, before the board and its rules are bound to it.
    revision: String,
    on: GradedOn,
    copper_check: Value,
    /// What reading the board left to say.
    warnings: Vec<String>,
    /// Why KiCad may not apply the project's custom rules ([`rules_fault`]).
    rules_fault: Option<String>,
}

enum Read {
    Refused(CallToolResult),
    Import(Box<Import>),
}

async fn handle_plan_routed_board_import(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let routed_path = get_path(args, "routed_board_path")?;
    let skip_creepage = match &args["skip_creepage"] {
        Value::Null => false,
        Value::Bool(skip) => *skip,
        _ => return Ok(invalid_arg("skip_creepage", "must be a boolean")),
    };
    for (field, path) in [("board", &board_path), ("routed_board_path", &routed_path)] {
        if !extension_is(path, "kicad_pcb") {
            return Ok(invalid_arg(field, "must have the .kicad_pcb extension"));
        }
    }
    // The project is beside the path KiCad was given, not beside the target of
    // a link to the board.
    let project_board = std::path::absolute(&board_path).unwrap_or_else(|_| board_path.clone());
    let board_path = crate::tools::canonical_or_raw(&board_path);
    if crate::tools::canonical_or_raw(&routed_path) == board_path {
        return Ok(invalid_arg(
            "routed_board_path",
            "is the board itself; name the file the router wrote",
        ));
    }
    let routed = match std::fs::read(&routed_path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => return Ok(malformed(&routed_path, "it is not UTF-8 text".to_string())),
        },
        Err(error) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::FileNotFound {
                    path: args["routed_board_path"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    absolute_path: std::path::absolute(&routed_path)
                        .unwrap_or_else(|_| routed_path.clone())
                        .display()
                        .to_string(),
                },
                format!(
                    "Cannot read the routed board {}: {error}. Nothing was sent to KiCad.",
                    routed_path.display()
                ),
            ));
        }
    };
    let project = match saved_project(&project_board) {
        Ok(project) => project,
        Err(reason) => return Ok(refused(vec![reason], json!({}))),
    };

    let (path, routed_file) = (project_board.clone(), routed_path.clone());
    let import = match with_bound_board_ipc_classified(ctx, &board_path, move |client, document| {
        read(client, document, &path, &routed_file, &routed, &project)
    })
    .await?
    {
        Ok(BoardBinding::Bound(Read::Import(import))) => import,
        Ok(BoardBinding::Bound(Read::Refused(result))) => return Ok(result),
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(failure) => return Ok(failed(TOOL, failure)),
    };

    const NOT_RUN: &str = "the DRC of the board's copies could not run";
    let (text, mut planned) =
        candidate_text(&import.on.board_text, &import.plan).with_context(|| {
            format!("{NOT_RUN}: KiCad's text of the board does not end in a parenthesis")
        })?;
    for label in planned.values_mut() {
        *label = place(&import.comparison, label);
    }
    let cli_path = &ctx.config.kicad_cli;
    // Each error of a track: with new copper beside it KiCad could otherwise
    // report another old error first, which would look new.
    let findings = cli::ExcludedFindings::IncludeWithEachTrackError;
    let (before, after) = tokio::try_join!(
        check_copy(
            cli_path,
            &project_board,
            &import.on.board_text,
            skip_creepage,
            findings
        ),
        check_copy(cli_path, &project_board, &text, skip_creepage, findings),
    )
    .context(NOT_RUN)?;
    let grade = Grade::new(&import, &before, &after, &planned, &text);

    // What was graded must still be what KiCad holds.
    let path = project_board.clone();
    let now = match with_bound_board_ipc_classified(ctx, &board_path, move |client, document| {
        GradedOn::read(client, document, &path)
    })
    .await?
    {
        Ok(BoardBinding::Bound(now)) => now,
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(failure) => return Ok(failed(TOOL, failure)),
    };
    if now != import.on {
        return Ok(crate::tools::stale_plan_result(
            &board_path,
            "The board KiCad holds or its project's rules or text variables changed while the routed board was \
             graded against them. Nothing was written and no plan was kept; call \
             plan_routed_board_import again. If the change matters to the routing, route a copy \
             of the board as it is now.",
        ));
    }

    let mut answer = grade.report(&import);
    if !grade.blocked.is_empty() {
        return Ok(refused(grade.blocked, answer));
    }
    let revision = graded_revision(&import.revision, &import.on);
    ctx.get_or_init_extension::<KeptPlans>().keep(
        revision.clone(),
        &board_path,
        &import.request,
        Some(&project_board),
    );
    answer["plan_revision"] = json!(revision);
    answer["board"] = json!(board_path);
    answer["routed_board_path"] = json!(routed_path);
    answer["mutated"] = json!(false);
    Ok(CallToolResult::json(&answer))
}

fn malformed(path: &Path, reason: String) -> CallToolResult {
    let message = format!(
        "The routed board {} cannot be read: {reason}. Nothing was written.",
        path.display()
    );
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: path.display().to_string(),
            reason,
        },
        message,
    )
}

/// The import is not safe to apply, with what was found out before that was
/// known. Nothing was sent to KiCad but reads.
fn refused(mut reasons: Vec<String>, mut evidence: Value) -> CallToolResult {
    let count = reasons.len();
    if count > LISTED {
        reasons.truncate(LISTED);
        reasons.push(format!("and {} more", count - LISTED));
    }
    let shown = reasons
        .iter()
        .take(LISTED_FAULTS)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    let more = if reasons.len() > LISTED_FAULTS {
        "; see error.reasons for the rest"
    } else {
        ""
    };
    evidence["message"] = json!(format!(
        "{TOOL} refused the routed board: {shown}{more}. Nothing was written and no plan was \
         kept."
    ));
    evidence["error"] = json!(ToolErrorKind::PlanBlocked {
        operation: TOOL.to_string(),
        reasons,
    });
    CallToolResult {
        content: vec![ToolContent::Text {
            text: evidence.to_string(),
        }],
        is_error: true,
    }
}

/// The board's saved project, whose rules the DRC applies. Without one
/// kicad-cli would check KiCad's defaults and find nothing wrong.
fn saved_project(board_path: &Path) -> Result<Value, String> {
    let path = board_path.with_extension("kicad_pro");
    let text = std::fs::read_to_string(&path).map_err(|error| {
        format!(
            "the board's project {} cannot be read ({error}), so there are no rules to check \
             the copper under",
            path.display()
        )
    })?;
    match serde_json::from_str(&text) {
        Ok(project @ Value::Object(_)) => Ok(project),
        _ => Err(format!(
            "the board's project {} is not a KiCad project file",
            path.display()
        )),
    }
}

/// Compare the routed board with the one KiCad holds and check its new copper
/// against it. Reads only.
fn read(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    project_board: &Path,
    routed_path: &Path,
    routed: &str,
    project: &Value,
) -> anyhow::Result<Read> {
    let on = GradedOn::read(client, document.clone(), project_board)?;
    let comparison = match routed_board::compare(&on.board_text, routed) {
        Ok(comparison) => comparison,
        Err(Unreadable::Routed(reason)) => {
            return Ok(Read::Refused(malformed(routed_path, reason)));
        }
        Err(Unreadable::Board(reason)) => {
            anyhow::bail!("KiCad's text of the board cannot be read: {reason}")
        }
    };
    if !comparison.differences.is_empty() {
        return Ok(Read::Refused(refused(
            comparison
                .differences
                .iter()
                .map(|difference| {
                    format!("the routed file is not this board plus tracks and vias: {difference}")
                })
                .collect(),
            json!({}),
        )));
    }
    if comparison.tracks.is_empty() && comparison.vias.is_empty() {
        return Ok(Read::Refused(refused(
            vec!["the routed file has no track or via the board lacks".to_string()],
            json!({}),
        )));
    }

    let (unsaved, trusted) = unsaved_sizes(project, &on.classes);
    if !unsaved.is_empty() {
        let more = unsaved.len().saturating_sub(LISTED_FAULTS);
        let nets = unsaved[..unsaved.len() - more].join(", ");
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        return Ok(Read::Refused(refused(
            vec![format!(
                "KiCad holds other net class sizes than the saved project, whose rules the DRC \
                 applies, for {nets}{more}: save the board in KiCad, so that its project is \
                 saved too, and plan the import again"
            )],
            json!({}),
        )));
    }

    let mut warnings = Vec::new();
    if !trusted.is_empty() {
        warnings.push(format!(
            "the net classes {} name nets by a pattern only KiCad can read, so the nets KiCad \
             gives them were taken to be the ones the saved project gives them",
            trusted.join(", ")
        ));
    }
    let nets = client.get_nets_in(document.clone())?;
    let enabled = client.get_enabled_layers_in(document.clone())?;
    let resolved = parse_request(&copper_arguments(&comparison))
        .and_then(|request| Ok((resolve(&request, &nets, &enabled)?, request)));
    let (plan, request) = match resolved {
        Ok(resolved) => resolved,
        Err(faults) => {
            return Ok(Read::Refused(refused(
                faults
                    .iter()
                    .map(|fault| {
                        format!(
                            "the new {} cannot be created: {}",
                            place(&comparison, &fault.field),
                            fault.reason
                        )
                    })
                    .collect(),
                json!({}),
            )));
        }
    };
    let revision = plan_revision(&document, &nets, &enabled, &plan);
    let copper = plan.planned_copper(|label| place(&comparison, &label));
    let check = pcb_copper_check::check_planned(client, document, &copper, &HashSet::new())?;
    let mut touching = check.conflict_reasons();
    touching.extend(pcb_copper_check::planned_contacts(&copper));
    let copper_check = check.report();
    if !touching.is_empty() {
        return Ok(Read::Refused(refused(
            touching,
            json!({ "copper_check": copper_check }),
        )));
    }
    Ok(Read::Import(Box::new(Import {
        rules_fault: rules_fault(project_board, &on.board_text),
        comparison,
        request,
        plan,
        revision,
        on,
        copper_check,
        warnings,
    })))
}

/// The first fault in the project's custom rules. KiCad leaves out the whole
/// file for one, and kicad-cli's DRC says nothing of it.
fn rules_fault(project_board: &Path, board_text: &str) -> Option<String> {
    let path = project_board.with_extension("kicad_dru");
    let rules = match std::fs::read(&path) {
        Ok(rules) => rules,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => return Some(error.to_string()),
    };
    let Ok(rules) = String::from_utf8(rules) else {
        return Some("it is not UTF-8 text".to_string());
    };
    let rules_board = copperpour_sexp::parse_sexp(board_text)
        .map(|board| crate::tools::dru_rules::RulesBoard::of(&board))
        .unwrap_or_default();
    let checked = crate::tools::dru_rules::check_rules(&rules, &rules_board);
    checked.faults.into_iter().next()
}

/// The new copper as `apply_copper`'s arguments, so that both take a plan
/// through the same checks. A nanometre survives the trip through millimetres.
fn copper_arguments(comparison: &Comparison) -> Value {
    let point = |(x, y): Point| json!({ "x": nm_to_mm(x), "y": nm_to_mm(y) });
    json!({
        "tracks": comparison.tracks.iter().map(|track| json!({
            "start": point(track.start),
            "end": point(track.end),
            "width": nm_to_mm(track.width),
            "layer": track.layer,
            "net": track.net,
        })).collect::<Vec<_>>(),
        "vias": comparison.vias.iter().map(|via| json!({
            "position": point(via.position),
            "size": nm_to_mm(via.size),
            "drill": nm_to_mm(via.drill),
            "via_type": via.via_type,
            "start_layer": via.layers.0,
            "end_layer": via.layers.1,
            "net": via.net,
        })).collect::<Vec<_>>(),
    })
}

/// Where the item `apply_copper` calls `label` is, `tracks[3]` or a field of
/// it: the caller never sees the list it is an index into.
fn place(comparison: &Comparison, label: &str) -> String {
    let (item, field) = label.split_once('.').unwrap_or((label, ""));
    let index = |kind: &str| -> Option<usize> {
        item.strip_prefix(kind)?
            .strip_prefix('[')?
            .strip_suffix(']')?
            .parse()
            .ok()
    };
    let place = index("tracks")
        .and_then(|index| comparison.tracks.get(index))
        .map(|track| {
            format!(
                "track {}-{} on {}",
                point_text(track.start),
                point_text(track.end),
                track.layer
            )
        })
        .or_else(|| {
            let via = comparison.vias.get(index("vias")?)?;
            Some(format!("via at {}", point_text(via.position)))
        });
    match place {
        Some(place) if field.is_empty() => place,
        Some(place) => format!("{place} ({field})"),
        None => label.to_string(),
    }
}

/// The net class sizes a DRC or this grade depends on: each one's name in a
/// project file and its nanometres for a net in KiCad.
type Size = (&'static str, fn(&NetClassBoardSettings) -> Option<i64>);
const SIZES: [Size; 8] = [
    ("clearance", |class| {
        Some(class.clearance.as_ref()?.value_nm)
    }),
    ("track_width", |class| positive(&class.track_width)),
    ("via_diameter", |class| diameter(&class.via_stack)),
    ("via_drill", |class| drill(&class.via_stack)),
    ("microvia_diameter", |class| diameter(&class.microvia_stack)),
    ("microvia_drill", |class| drill(&class.microvia_stack)),
    ("diff_pair_width", |class| {
        positive(&class.diff_pair_track_width)
    }),
    ("diff_pair_gap", |class| positive(&class.diff_pair_gap)),
];

fn positive(distance: &Option<Distance>) -> Option<i64> {
    distance
        .as_ref()
        .map(|distance| distance.value_nm)
        .filter(|nm| *nm > 0)
}

fn diameter(stack: &Option<PadStack>) -> Option<i64> {
    let layers = &stack.as_ref()?.copper_layers;
    layers
        .iter()
        .filter_map(|layer| layer.size.as_ref())
        .map(|size| size.x_nm.max(size.y_nm))
        .filter(|nm| *nm > 0)
        .max()
}

fn drill(stack: &Option<PadStack>) -> Option<i64> {
    let diameter = stack.as_ref()?.drill.as_ref()?.diameter.as_ref()?;
    Some(diameter.x_nm.max(diameter.y_nm)).filter(|nm| *nm > 0)
}

/// A net class pattern of the project file, as far as it is read here.
struct ClassPattern {
    class: String,
    pattern: NetclassPattern,
    /// Whether only KiCad can say which nets it names. KiCad 10.0.9 expands a
    /// bus, `D[0..3]` or `{A B}`, in its own way: `P{A B}` names `A` and `B`,
    /// and `D[0..3]X` names `D0X` alone. It anchors `A|B` as `^A|B$`, so that
    /// also names `AX`. A pattern that is no expression to
    /// the `regex` crate can still be one to KiCad's.
    opaque: bool,
}

/// The nets whose sizes in KiCad are not those the saved project gives them,
/// and the classes KiCad had to be asked for which nets they have.
///
/// The saved project is read as KiCad merges a net's classes
/// (`NET_SETTINGS::makeEffectiveNetclass`): each size from the class of the
/// lowest `priority` that sets it, and from Default when none does.
fn unsaved_sizes(project: &Value, live: &BTreeMap<String, NetClass>) -> (Vec<String>, Vec<String>) {
    let settings = &project["net_settings"];
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let classes = list(&settings["classes"]);
    let patterns: Vec<ClassPattern> = list(&settings["netclass_patterns"])
        .iter()
        .filter_map(|entry| {
            let text = entry["pattern"].as_str()?;
            let pattern = NetclassPattern::new(text);
            Some(ClassPattern {
                class: entry["netclass"].as_str()?.to_string(),
                opaque: (pattern.expression.is_none() && text.contains(['{', '(', '[', '\\']))
                    || (text.contains('[') && text.contains(".."))
                    || text.contains('|'),
                pattern,
            })
        })
        .collect();
    let mut trusted = BTreeSet::new();
    let mut unsaved = Vec::new();
    for (net, live) in live {
        let shown = unescape(net);
        let mut assigned: BTreeSet<String> = BTreeSet::new();
        for name in [net.as_str(), &shown] {
            match &settings["netclass_assignments"][name] {
                Value::String(class) => {
                    assigned.insert(class.clone());
                }
                classes => assigned.extend(
                    list(classes)
                        .iter()
                        .filter_map(|class| class.as_str().map(str::to_string)),
                ),
            }
        }
        for entry in &patterns {
            let names = entry.pattern.names(net);
            // KiCad matches the escaped name; ask it where that matters.
            let named = if entry.opaque || names != entry.pattern.names(&shown) {
                trusted.insert(entry.class.clone());
                live.name == entry.class || live.constituents.contains(&entry.class)
            } else {
                names
            };
            if named {
                assigned.insert(entry.class.clone());
            }
        }
        let mut merged: Vec<&Value> = classes
            .iter()
            .filter(|class| {
                class["name"]
                    .as_str()
                    .is_some_and(|name| name != "Default" && assigned.contains(name))
            })
            .collect();
        merged.sort_by_key(|class| class["priority"].as_i64().unwrap_or(i64::MAX));
        merged.extend(classes.iter().filter(|class| class["name"] == "Default"));
        let differs = SIZES.iter().any(|(key, of)| {
            let saved = merged.iter().find_map(|class| class[key].as_f64());
            match (saved, live.board.as_ref().and_then(of)) {
                (Some(saved), Some(live)) => (saved - nm_to_mm(live)).abs() > 1e-6,
                _ => false,
            }
        });
        if differs {
            unsaved.push(shown);
        }
    }
    (unsaved, trusted.into_iter().collect())
}

/// Copper of one net below the size its net class gives it.
#[derive(Debug, PartialEq, Serialize)]
struct Narrowed {
    what: &'static str,
    class_size_mm: f64,
    /// The smallest there is.
    smallest_mm: f64,
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    length_mm: Option<f64>,
}

/// What two DRC reports, of the board without and with the new copper, say
/// the copper does.
struct Grade {
    success: bool,
    /// Why the plan is not safe to apply; empty when it is.
    blocked: Vec<String>,
    /// Why `success` cannot be claimed although nothing was found wrong.
    unproven: Vec<String>,
    warnings: Vec<String>,
    nets: Vec<Value>,
    open_elsewhere: Vec<Value>,
    drc: Value,
}

impl Grade {
    fn new(
        import: &Import,
        before: &cli::DrcReport,
        after: &cli::DrcReport,
        planned: &HashMap<String, String>,
        text: &str,
    ) -> Self {
        let mut blocked = Vec::new();
        let mut unproven = Vec::new();
        let mut warnings = import.warnings.clone();
        warnings.extend(import.comparison.not_carried.iter().cloned());

        let (new_findings, unsure) = new_findings(before, after, planned, text);
        blocked.extend(
            new_findings
                .iter()
                .filter(|finding| finding.severity == "error")
                .map(|finding| {
                    let items = finding
                        .items
                        .iter()
                        .map(|item| item.description.as_str())
                        .collect::<Vec<_>>()
                        .join(" and ");
                    format!(
                        "new DRC error {}: {} ({items})",
                        finding.rule, finding.description
                    )
                }),
        );

        let mut lenient: BTreeMap<&str, usize> = BTreeMap::new();
        for finding in new_findings
            .iter()
            .filter(|finding| finding.severity != "error")
        {
            if let Some(rule) = COPPER_CHECKS.iter().find(|rule| **rule == finding.rule) {
                *lenient.entry(rule).or_default() += 1;
            }
        }
        unproven.extend(lenient.iter().map(|(rule, count)| {
            format!(
                "{count} new finding{} of {rule}, which the project's rules do not make an error",
                if *count == 1 { "" } else { "s" }
            )
        }));
        match &after.ignored_checks {
            None => unproven.push(
                "kicad-cli's report does not say which checks the project ignores".to_string(),
            ),
            Some(ignored) => unproven.extend(
                ignored
                    .iter()
                    .filter(|check| COPPER_CHECKS.contains(&check.key.as_str()))
                    .map(|check| format!("the project ignores the DRC check {}", check.key)),
            ),
        }
        let limited = crate::tools::drc::rules_at_kicad_limit(after);
        unproven.extend(
            limited
                .keys()
                .filter(|rule| COPPER_CHECKS.contains(rule))
                .map(|rule| {
                    format!(
                        "KiCad stopped recording {rule} at its limit, so a finding may be missing"
                    )
                }),
        );
        if let Some(fault) = &import.rules_fault {
            unproven.push(format!(
                "the project's custom rules may not have been applied, as KiCad leaves out the \
                 whole file for one fault: {fault}"
            ));
        }
        if after.creepage_skipped {
            unproven.push("the project's creepage constraints were not checked".to_string());
        }
        if !unsure.is_empty() {
            unproven.push(format!(
                "KiCad stopped recording {} at its limit on the board as it is, so findings that \
                 do not name new copper could not be told from old ones",
                unsure.join(", ")
            ));
        }

        let open_before = missing_connections(before, &import.on.board_text);
        let open_after = missing_connections(after, text);
        if let Some(reason) = &open_after.incomplete {
            unproven.push(format!(
                "the nets left open may not all be listed: {reason}"
            ));
        }
        let unclear = open_after.shared_of(&import.plan);
        unproven.extend(shown_alike(&unclear));
        let count = |open: &OpenNets, net: &str| open.counts.get(&unescape(net)).copied();
        let (mut nets, mut complete) = (Vec::new(), true);
        let mut poured = Vec::new();
        for net in import.plan.net_names() {
            let open = count(&open_after, net);
            let status = match (open, &open_after.incomplete) {
                (Some(_), _) if unclear.contains(&unescape(net)) => "unknown",
                (Some(_), _) => "open",
                (None, Some(_)) => "unknown",
                (None, None) => "connected",
            };
            let mut entry = json!({ "net": net, "status": status });
            entry["unconnected_count_before"] =
                match (count(&open_before, net), &open_before.incomplete) {
                    _ if open_before.shared.contains(&unescape(net)) => Value::Null,
                    (Some(count), None) => json!(count),
                    (None, None) => json!(0),
                    (_, Some(_)) => Value::Null,
                };
            entry["unconnected_count_after"] = match status {
                "unknown" => Value::Null,
                _ => json!(open.unwrap_or(0)),
            };
            let tracks: Vec<&TrackRequest> = import
                .plan
                .tracks
                .iter()
                .filter(|(track, _)| track.net == net)
                .map(|(track, _)| track)
                .collect();
            let vias: Vec<&ViaRequest> = import
                .plan
                .vias
                .iter()
                .filter(|(via, _)| via.net == net)
                .map(|(via, _)| via)
                .collect();
            entry["track_count"] = json!(tracks.len());
            entry["via_count"] = json!(vias.len());
            entry["length_mm"] = json!(length_mm(tracks.iter().copied()));
            let class = import
                .on
                .classes
                .get(net)
                .and_then(|class| class.board.as_ref());
            // KiCad gives a pair its own width.
            let paired = pcb_diff_pair_peer(net)
                .is_some_and(|(_, peer)| import.on.classes.contains_key(&peer));
            match narrowed(class, paired, &tracks, &vias) {
                Some(narrowed) if narrowed.is_empty() => {}
                Some(narrowed) => {
                    complete = false;
                    entry["narrowed"] = json!(narrowed);
                }
                None => unproven.push(format!(
                    "KiCad gives no net class sizes to compare {net}'s copper with"
                )),
            }
            complete &= status == "connected";
            if import.comparison.zone_nets.contains(net) && !tracks.is_empty() {
                poured.push(net);
            }
            nets.push(entry);
        }
        if !poured.is_empty() {
            warnings.push(format!(
                "{} {} a copper zone and got new tracks: check that they join pads to the zone \
                 and do not stand in for it",
                poured.join(", "),
                if poured.len() == 1 { "has" } else { "have" }
            ));
        }

        let with_copper: BTreeSet<String> =
            import.plan.net_names().into_iter().map(unescape).collect();
        // A gap between two items the board already had. The new copper cannot
        // add one by being unfinished, only by taking a zone's fill away.
        let mut old_gaps = after.clone();
        for connection in old_gaps.unconnected_items.iter_mut() {
            connection.retain(|connection| !names_planned(connection, planned));
        }
        let old_gaps = missing_connections(&old_gaps, text);
        for (net, after) in &old_gaps.counts {
            let before = open_before.counts.get(net).copied().unwrap_or(0);
            if *after > before {
                let which = if old_gaps.shared.contains(net) {
                    " (a name KiCad shows for two nets)"
                } else {
                    ""
                };
                let worse = format!(
                    "{net}{which} has {after} missing connection{} between items the board already had, \
                     instead of {before}",
                    if *after == 1 { "" } else { "s" }
                );
                // A report cut short does not say what was missing before.
                if open_before.incomplete.is_none() {
                    blocked.push(format!("the new copper cuts a net apart: {worse}"));
                } else {
                    unproven.push(format!("{worse}, though the list of those is not whole"));
                }
            }
        }
        let open_elsewhere = open_after
            .counts
            .iter()
            .filter(|(net, _)| !with_copper.contains(*net))
            .map(|(net, count)| {
                let mut entry = json!({ "net": net, "unconnected_count": count });
                if open_after.shared.contains(net) {
                    entry["shown_for_two_nets"] = json!(true);
                }
                entry
            })
            .collect();

        let bounded = crate::tools::BoundedList::new(&new_findings, LISTED);
        let errors = new_findings
            .iter()
            .filter(|finding| finding.severity == "error")
            .count();
        let drc = json!({
            "new_error_count": errors,
            "new_other_count": new_findings.len() - errors,
            "shown": bounded.shown,
            "truncated": bounded.truncated,
            "new_findings": bounded
                .items
                .iter()
                .map(|finding| finding_json(finding, planned))
                .collect::<Vec<_>>(),
            "rules_at_kicad_limit": limited,
            "zones_refilled": true,
            "project_rules_applied": import.rules_fault.is_none(),
            "creepage_skipped": after.creepage_skipped,
        });
        Grade {
            success: complete && blocked.is_empty() && unproven.is_empty(),
            blocked,
            unproven,
            warnings,
            nets,
            open_elsewhere,
            drc,
        }
    }

    fn report(&self, import: &Import) -> Value {
        let elsewhere = crate::tools::BoundedList::new(&self.open_elsewhere, LISTED);
        json!({
            "success": self.success,
            "track_count": import.plan.tracks.len(),
            "via_count": import.plan.vias.len(),
            "already_on_board_count": import.comparison.unchanged,
            "nets": self.nets,
            "nets_open_without_new_copper": {
                "count": elsewhere.count,
                "truncated": elsewhere.truncated,
                "nets": elsewhere.items,
            },
            "copper_check": import.copper_check,
            "drc": self.drc,
            "unproven": self.unproven,
            "warnings": self.warnings,
            "zone_refill_required": import.comparison.has_pours,
        })
    }
}

/// The findings of `after` that `before` does not have, errors first, and the
/// rules whose findings cannot be told apart because KiCad stopped recording
/// them in `before`. A finding is the same when its rule and its items are;
/// where it lies and how it reads can change with the zones around it. An item
/// goes by its UUID only when `text`, the checked copy, has it: KiCad gives the
/// board itself another one each time it loads it.
fn new_findings(
    before: &cli::DrcReport,
    after: &cli::DrcReport,
    planned: &HashMap<String, String>,
    text: &str,
) -> (Vec<cli::DrcViolation>, Vec<String>) {
    let quoted: HashSet<&str> = text.split('"').collect();
    let key = |finding: &cli::DrcViolation| -> (String, Vec<String>) {
        let mut items: Vec<String> = finding
            .items
            .iter()
            .map(|item| match &item.uuid {
                Some(uuid) if quoted.contains(uuid.as_str()) => uuid.clone(),
                _ => item.description.clone(),
            })
            .collect();
        items.sort_unstable();
        (finding.rule.clone(), items)
    };
    let limited = crate::tools::drc::rules_at_kicad_limit(before);
    let mut known: HashMap<_, usize> = HashMap::new();
    for finding in &before.violations {
        *known.entry(key(finding)).or_default() += 1;
    }
    let mut unsure = BTreeSet::new();
    let mut new = Vec::new();
    for finding in &after.violations {
        if let Some(count) = known.get_mut(&key(finding))
            && *count > 0
        {
            *count -= 1;
            continue;
        }
        if finding.exclusion_comment.is_some() {
            continue;
        }
        if !names_planned(finding, planned) && limited.contains_key(finding.rule.as_str()) {
            unsure.insert(finding.rule.clone());
            continue;
        }
        new.push(finding.clone());
    }
    new.sort_by_key(|finding| std::cmp::Reverse(crate::tools::severity_rank(&finding.severity)));
    (new, unsure.into_iter().collect())
}

/// Whether a finding of the copy names one of the planned items.
fn names_planned(finding: &cli::DrcViolation, planned: &HashMap<String, String>) -> bool {
    finding.items.iter().any(|item| {
        item.uuid
            .as_ref()
            .is_some_and(|uuid| planned.contains_key(uuid))
    })
}

fn length_mm<'a>(tracks: impl Iterator<Item = &'a TrackRequest>) -> f64 {
    let nm: f64 = tracks
        .map(|track| {
            let (dx, dy) = (track.end.0 - track.start.0, track.end.1 - track.start.1);
            (dx as f64).hypot(dy as f64)
        })
        .sum();
    (nm / 1e3).round() / 1e3
}

/// What of a net's new copper is below its class, or `None` when KiCad did not
/// say how large that is. A net of a differential pair can be as narrow as its
/// class makes a pair, and a microvia has sizes of its own.
fn narrowed(
    class: Option<&NetClassBoardSettings>,
    paired: bool,
    tracks: &[&TrackRequest],
    vias: &[&ViaRequest],
) -> Option<Vec<Narrowed>> {
    let below = |what, limit: i64, sizes: &mut dyn Iterator<Item = i64>| {
        let short: Vec<i64> = sizes.filter(|size| *size < limit).collect();
        Some(Narrowed {
            what,
            class_size_mm: nm_to_mm(limit),
            smallest_mm: nm_to_mm(*short.iter().min()?),
            count: short.len(),
            length_mm: None,
        })
    };
    let mut found = Vec::new();
    if !tracks.is_empty() {
        let class = class?;
        let width = positive(&class.track_width)?;
        let limit = match positive(&class.diff_pair_track_width) {
            Some(pair) if paired => pair.min(width),
            _ => width,
        };
        found.extend(
            below(
                "track_width",
                limit,
                &mut tracks.iter().map(|track| track.width),
            )
            .map(|narrowed| Narrowed {
                length_mm: Some(length_mm(
                    tracks.iter().copied().filter(|track| track.width < limit),
                )),
                ..narrowed
            }),
        );
    }
    let (micro, other): (Vec<&ViaRequest>, Vec<&ViaRequest>) = vias
        .iter()
        .partition(|via| via.via_type == ViaType::VtMicro);
    for (vias, stack, size, hole) in [
        (
            other,
            class.map(|class| &class.via_stack),
            "via_diameter",
            "via_drill",
        ),
        (
            micro,
            class.map(|class| &class.microvia_stack),
            "microvia_diameter",
            "microvia_drill",
        ),
    ] {
        if vias.is_empty() {
            continue;
        }
        let stack = stack?;
        found.extend(below(
            size,
            diameter(stack)?,
            &mut vias.iter().map(|via| via.size),
        ));
        found.extend(below(
            hole,
            drill(stack)?,
            &mut vias.iter().map(|via| via.drill),
        ));
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KiCad 10 leaves out a rules file with a net chain constraint, and only
    /// KiCad 11 opens a board saved in its format.
    #[test]
    fn a_net_chain_rule_is_a_fault_beside_a_kicad_10_board_only() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            board.with_extension("kicad_dru"),
            "(version 1)\n(rule \"chain\" (constraint net_chain_length (max 50mm)))\n",
        )
        .unwrap();
        let kicad_10 = include_str!(
            "../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
        );
        let kicad_11 =
            include_str!("../../../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_pcb");
        let fault = rules_fault(&board, kicad_10).unwrap();
        assert!(
            fault.contains("'net_chain_length' is a KiCad 11 constraint"),
            "{fault}"
        );
        assert_eq!(rules_fault(&board, kicad_11), None);
    }

    /// KiCad 11's `hole_aspect_ratio` and `microvia_stack_depth` are faults
    /// beside a KiCad 10 board only.
    #[test]
    fn hole_and_stack_rules_are_faults_beside_a_kicad_10_board_only() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let kicad_10 = include_str!(
            "../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
        );
        let kicad_11 =
            include_str!("../../../../copperpour-core/tests/fixtures/via_stacks_kicad11.kicad_pcb");
        for kind in ["hole_aspect_ratio", "microvia_stack_depth"] {
            std::fs::write(
                board.with_extension("kicad_dru"),
                format!("(version 1)\n(rule \"vias\" (constraint {kind} (max 2)))\n"),
            )
            .unwrap();
            let fault = rules_fault(&board, kicad_10).unwrap();
            assert!(
                fault.contains(&format!("'{kind}' is a KiCad 11 constraint")),
                "{kind}: {fault}"
            );
            assert_eq!(rules_fault(&board, kicad_11), None, "{kind}");
        }
    }

    /// A warning or ignored check on either new KiCad 11 constraint leaves
    /// `plan_routed_board_import` unproven instead of claiming `success: true`.
    #[test]
    fn hole_and_stack_warnings_mark_the_import_unproven() {
        for kind in ["hole_aspect_ratio", "microvia_stack_depth"] {
            let import = Import {
                comparison: Comparison {
                    tracks: vec![],
                    vias: vec![],
                    unchanged: 0,
                    differences: vec![],
                    not_carried: vec![],
                    zone_nets: BTreeSet::new(),
                    has_pours: false,
                },
                request: Request {
                    tracks: vec![],
                    arcs: vec![],
                    vias: vec![],
                    remove: vec![],
                },
                plan: Plan {
                    tracks: vec![],
                    arcs: vec![],
                    vias: vec![],
                    removed: vec![],
                },
                revision: String::new(),
                on: GradedOn {
                    board_text: String::new(),
                    rules: String::new(),
                    classes: BTreeMap::new(),
                },
                copper_check: json!({}),
                warnings: vec![],
                rules_fault: None,
            };
            let before = cli::DrcReport {
                violations: vec![],
                unconnected_items: Some(vec![]),
                schematic_parity: None,
                ownership_diagnostic: None,
                schematic_parity_diagnostic: None,
                creepage_skipped: false,
                ignored_checks: Some(vec![]),
                ignored_checks_diagnostic: None,
            };
            let mut warned = before.clone();
            warned.violations.push(cli::DrcViolation {
                rule: kind.to_string(),
                severity: "warning".to_string(),
                description: format!("mock {kind}"),
                pos: None,
                items: vec![],
                exclusion_comment: None,
            });
            let grade = Grade::new(&import, &before, &warned, &HashMap::new(), "(kicad_pcb)");
            assert!(!grade.success, "{kind} warning");
            assert!(
                grade
                    .unproven
                    .iter()
                    .any(|reason| reason.contains(&format!("of {kind},"))),
                "{kind} warning: {:?}",
                grade.unproven
            );

            let mut ignored = before.clone();
            ignored.ignored_checks = Some(vec![cli::IgnoredCheck {
                key: kind.to_string(),
                description: format!("mock {kind}"),
            }]);
            let grade = Grade::new(&import, &before, &ignored, &HashMap::new(), "(kicad_pcb)");
            assert!(!grade.success, "{kind} ignored");
            assert!(
                grade
                    .unproven
                    .iter()
                    .any(|reason| reason.contains(&format!("ignores the DRC check {kind}"))),
                "{kind} ignored: {:?}",
                grade.unproven
            );
        }
    }

    fn distance(mm: f64) -> Option<Distance> {
        Some(Distance {
            value_nm: builders::mm_to_nm(mm),
        })
    }

    fn stack(size: f64, drill: f64) -> Option<PadStack> {
        use kiapi::board::types::{DrillProperties, PadStackLayer};
        let square = |mm: f64| {
            let nm = builders::mm_to_nm(mm);
            Some(kiapi::common::types::Vector2 { x_nm: nm, y_nm: nm })
        };
        Some(PadStack {
            copper_layers: vec![PadStackLayer {
                size: square(size),
                ..Default::default()
            }],
            drill: Some(DrillProperties {
                diameter: square(drill),
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    fn class(clearance: f64, track_width: f64, of: &[&str]) -> NetClass {
        NetClass {
            constituents: of.iter().map(|class| class.to_string()).collect(),
            board: Some(NetClassBoardSettings {
                clearance: distance(clearance),
                track_width: distance(track_width),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// Each size comes from the class of the lowest priority that sets it.
    #[test]
    fn saved_sizes_merge_a_nets_classes_as_kicad_does() {
        let project = json!({ "net_settings": {
            "classes": [
                { "name": "Default", "priority": 2147483647_i64, "clearance": 0.2, "track_width": 0.2 },
                { "name": "Wide", "priority": 1, "track_width": 0.5 },
                { "name": "Power", "priority": 0, "clearance": 0.3 },
                { "name": "Never", "priority": -1, "clearance": 9.0, "track_width": 9.0 },
            ],
            "netclass_assignments": { "VBUS": ["Wide", "Power"], "OLD": "Wide" },
            "netclass_patterns": [{ "pattern": "*_HV", "netclass": "Power" }],
        }});
        let live: BTreeMap<String, NetClass> = [
            ("VBUS", class(0.3, 0.5, &[])),
            ("OLD", class(0.2, 0.5, &[])),
            ("A_HV", class(0.3, 0.2, &[])),
            ("SIG", class(0.2, 0.2, &[])),
        ]
        .into_iter()
        .map(|(net, class)| (net.to_string(), class))
        .collect();
        assert_eq!(unsaved_sizes(&project, &live), (vec![], vec![]));
        for net in ["VBUS", "OLD", "A_HV", "SIG"] {
            let mut changed = live.clone();
            let board = changed.get_mut(net).unwrap().board.as_mut().unwrap();
            board.clearance = distance(0.25);
            assert_eq!(unsaved_sizes(&project, &changed).0, [net]);
        }
    }

    /// KiCad says which nets a bus pattern names; the sizes are still the
    /// saved ones.
    #[test]
    fn a_bus_pattern_names_the_nets_kicad_says_it_names() {
        for pattern in ["D[0..3]", "{D1 D2}", "(?=D)D.", "X|D1"] {
            let project = json!({ "net_settings": {
                "classes": [
                    { "name": "Default", "clearance": 0.2 },
                    { "name": "HV", "priority": 0, "clearance": 1.0 },
                ],
                "netclass_patterns": [{ "pattern": pattern, "netclass": "HV" }],
            }});
            let live = |clearance: f64| {
                BTreeMap::from([
                    ("D1".to_string(), class(clearance, 0.2, &["HV", "Default"])),
                    ("D4".to_string(), class(0.2, 0.2, &["Default"])),
                ])
            };
            assert_eq!(
                unsaved_sizes(&project, &live(1.0)),
                (vec![], vec!["HV".to_string()]),
                "{pattern}"
            );
            assert_eq!(unsaved_sizes(&project, &live(1.5)).0, ["D1"], "{pattern}");
        }

        // KiCad matches the name as it is stored, `{slash}` and all.
        let project = json!({ "net_settings": {
            "classes": [
                { "name": "Default", "clearance": 0.2 },
                { "name": "HV", "priority": 0, "clearance": 1.0 },
            ],
            "netclass_patterns": [{ "pattern": "/x/*", "netclass": "HV" }],
        }});
        let live = BTreeMap::from([("/x{slash}y".to_string(), class(0.2, 0.2, &["Default"]))]);
        assert_eq!(unsaved_sizes(&project, &live).0, Vec::<String>::new());
    }

    /// A pair is measured by its class's pair width and a microvia by its
    /// microvia sizes; everything else by the track and via sizes.
    #[test]
    fn copper_is_measured_by_the_size_of_its_kind() {
        let mut class = class(0.2, 0.2, &[]).board.unwrap();
        class.diff_pair_track_width = distance(0.15);
        class.via_stack = stack(0.6, 0.3);
        class.microvia_stack = stack(0.3, 0.1);
        let request = parse_request(&json!({
            "tracks": [{ "start": { "x": 0, "y": 0 }, "end": { "x": 3, "y": 4 },
                "width": 0.15, "layer": "F.Cu", "net": "D+" }],
            "vias": [
                { "position": { "x": 0, "y": 0 }, "size": 0.3, "drill": 0.1, "net": "D+",
                    "via_type": "micro", "start_layer": "F.Cu", "end_layer": "In1.Cu" },
                { "position": { "x": 3, "y": 4 }, "size": 0.6, "drill": 0.25, "net": "D+" },
            ],
        }))
        .unwrap();
        let tracks: Vec<&TrackRequest> = request.tracks.iter().collect();
        let vias: Vec<&ViaRequest> = request.vias.iter().collect();
        let short = |paired| -> Vec<(&str, f64, f64)> {
            narrowed(Some(&class), paired, &tracks, &vias)
                .unwrap()
                .iter()
                .map(|narrowed| (narrowed.what, narrowed.class_size_mm, narrowed.smallest_mm))
                .collect()
        };
        assert_eq!(short(true), [("via_drill", 0.3, 0.25)]);
        assert_eq!(
            short(false),
            [("track_width", 0.2, 0.15), ("via_drill", 0.3, 0.25)]
        );
        assert_eq!(narrowed(None, false, &tracks, &[]), None);
    }
}
