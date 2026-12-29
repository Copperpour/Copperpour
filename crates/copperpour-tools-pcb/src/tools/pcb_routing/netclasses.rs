//! Netclasses in `<project>.kicad_pro`: create, query, assign and delete, with the wildcard patterns that map nets to classes.

use super::tuning_profiles::refuse_unknown_profile;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::board_source::{self, BoardSource};
use crate::tools::pcb_board::{BoardWrite, attempt_ipc_write_in};
use crate::tools::{
    ToolContext, get_path, invalid_arg, opt_f64, opt_positive_f64, opt_str, opt_string, require_str,
};
use copperpour_ipc::builders::{mm_to_nm, nm_to_mm, vec2};
use copperpour_ipc::proto::kiapi::common::project::{NetClass, NetClassBoardSettings};
use serde_json::json;
use std::collections::HashSet;
use std::path::Path;

pub(super) fn stale_routing_target(target: String, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target,
            reason: message.clone(),
        },
        message,
    )
}

/// The sibling `<project>.kicad_pro`, which is where KiCad ≥ 7 keeps net
/// classes. The board file has no netclass container at all — the pre-#190
/// code inserted `(netclass …)` as a direct child of `(kicad_pcb`, a token
/// pcbnew's parser rejects, so the board no longer loaded.
fn project_settings_path(board_path: &std::path::Path) -> std::path::PathBuf {
    board_path.with_extension("kicad_pro")
}

fn missing_project_file(pro: &Path) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::file_not_found(pro),
        format!(
            "No project file at {} — net classes live in the .kicad_pro since KiCad 7, \
             and a class written anywhere else is never read. Create the project \
             (KiCad: File > Save a Copy, or place the board inside a project) and retry.",
            pro.display()
        ),
    )
}

/// Load the project JSON, refusing (rather than inventing a file KiCad never
/// reads) when it is absent.
///
/// Also returns the text read, which a write must still find on disk.
fn load_project_settings(
    board_path: &std::path::Path,
) -> anyhow::Result<Result<(std::path::PathBuf, String, serde_json::Value), CallToolResult>> {
    let pro = project_settings_path(board_path);
    if !pro.exists() {
        return Ok(Err(missing_project_file(&pro)));
    }
    let text = std::fs::read_to_string(&pro)?;
    let settings: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| anyhow::anyhow!("{} is not valid JSON: {e}", pro.display()))?;
    Ok(Ok((pro, text, settings)))
}

/// The guard of the netclass and tuning profile writers. Saving the board in
/// KiCad also rewrites the project file from KiCad's own copy, so an edit made
/// here while it holds the board is reported and then silently reverted (#791).
/// Eeschema rewrites it on save too and holds no board, so a project lock
/// refuses as well (#804). It runs before the read as well as the write: while
/// KiCad holds the project, the file can be older than what KiCad holds, so
/// even an answer that changes nothing would come from a stale copy.
pub(super) async fn refuse_while_kicad_holds_the_project(
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board_path: &std::path::Path,
    what: &str,
) -> anyhow::Result<Option<CallToolResult>> {
    if let Some(refusal) =
        crate::tools::pcb_board::refuse_if_board_open_in_kicad(ctx, board_path, what).await?
    {
        return Ok(Some(refusal));
    }
    Ok(crate::tools::pcb_board::refuse_if_project_locked_by_kicad(
        &project_settings_path(board_path),
        what,
    ))
}

/// The class every other class inherits from. `SetName` marks it on an exact
/// match (`netclass.h:96`), so casing matters.
const DEFAULT_CLASS_NAME: &str = "Default";

/// KiCad's own Default, field for field (`netclass.cpp:36-50`). Schematic
/// fields are mils, PCB fields mm.
///
/// A written Default replaces the one KiCad seeds rather than merging with it,
/// and nothing backfills it, so every key omitted here resolves from nothing.
/// Without `wire_width` that means no junction dots anywhere in the project,
/// silently (#326). See `docs/KICAD_NETCLASS_DEFAULTS.md`.
fn kicad_default_class() -> serde_json::Value {
    json!({
        // Ranks the Default last. A C++ int (`net_settings.cpp:69`), so not
        // widened past i32.
        "priority": i32::MAX,
        "schematic_color": "rgba(0, 0, 0, 0.000)",
        "pcb_color": "rgba(0, 0, 0, 0.000)",
        "tuning_profile": "",
        "wire_width": 6,
        "bus_width": 12,
        "line_style": 0,
        "clearance": 0.2,
        "track_width": 0.2,
        "via_diameter": 0.6,
        "via_drill": 0.3,
        "microvia_diameter": 0.3,
        "microvia_drill": 0.1,
        "diff_pair_width": 0.2,
        "diff_pair_gap": 0.25,
        "diff_pair_via_gap": 0.25
    })
}

/// Names `profile` in `class`, `""` clearing the one it has. A class without one
/// stays without the key.
fn set_tuning_profile_of(class: &mut serde_json::Value, profile: Option<&str>) {
    if let Some(profile) = profile
        && (!profile.is_empty() || own_tuning_profile(class).is_some())
    {
        class["tuning_profile"] = json!(profile);
    }
}

/// The profile a class names itself.
fn own_tuning_profile(class: &serde_json::Value) -> Option<&str> {
    class["tuning_profile"]
        .as_str()
        .filter(|profile| !profile.is_empty())
}

/// A class as KiCad's API holds it, in the project file's keys and
/// millimetres: its name, its priority and those of [`NETCLASS_FIELDS`] it
/// sets, with the tuning profile it names. KiCad keeps a via's size on its first
/// copper layer and its drill on the stack (`NETCLASS::Deserialize`,
/// `common/netclass.cpp` in 10.0.8).
fn class_from_kicad(class: &NetClass) -> serde_json::Value {
    let mut stored = json!({ "name": class.name });
    if let Some(priority) = class.priority {
        stored["priority"] = json!(priority);
    }
    let Some(board) = class.board.as_ref() else {
        return stored;
    };
    for (key, distance) in [
        ("clearance", &board.clearance),
        ("track_width", &board.track_width),
        ("diff_pair_width", &board.diff_pair_track_width),
        ("diff_pair_gap", &board.diff_pair_gap),
        ("diff_pair_via_gap", &board.diff_pair_via_gap),
    ] {
        if let Some(distance) = distance {
            stored[key] = json!(nm_to_mm(distance.value_nm));
        }
    }
    if let Some(stack) = &board.via_stack {
        if let Some(size) = stack.copper_layers.first().and_then(|layer| layer.size) {
            stored["via_diameter"] = json!(nm_to_mm(size.x_nm));
        }
        if let Some(drill) = stack.drill.as_ref().and_then(|drill| drill.diameter) {
            stored["via_drill"] = json!(nm_to_mm(drill.x_nm));
        }
    }
    if let Some(profile) = board.tuning_profile.as_deref().filter(|p| !p.is_empty()) {
        stored["tuning_profile"] = json!(profile);
    }
    stored
}

/// [`class_from_kicad`] reversed, for `SetNetClasses`. It carries the
/// priority, which KiCad replaces even when it is absent.
fn class_to_kicad(class: &serde_json::Value) -> NetClass {
    use copperpour_ipc::proto::kiapi::board::types as board;
    let distance = |key: &str| {
        class[key]
            .as_f64()
            .map(|mm| copperpour_ipc::proto::kiapi::common::types::Distance {
                value_nm: mm_to_nm(mm),
            })
    };
    let (diameter, drill) = (class["via_diameter"].as_f64(), class["via_drill"].as_f64());
    let via_stack = (diameter.is_some() || drill.is_some()).then(|| board::PadStack {
        copper_layers: diameter
            .map(|mm| board::PadStackLayer {
                layer: board::BoardLayer::BlFCu as i32,
                shape: board::PadStackShape::PssCircle as i32,
                size: Some(vec2(mm, mm)),
                ..Default::default()
            })
            .into_iter()
            .collect(),
        drill: drill.map(|mm| board::DrillProperties {
            diameter: Some(vec2(mm, mm)),
            ..Default::default()
        }),
        ..Default::default()
    });
    NetClass {
        name: class["name"].as_str().unwrap_or_default().to_string(),
        priority: class["priority"]
            .as_i64()
            .and_then(|priority| i32::try_from(priority).ok()),
        board: Some(NetClassBoardSettings {
            clearance: distance("clearance"),
            track_width: distance("track_width"),
            diff_pair_track_width: distance("diff_pair_width"),
            diff_pair_gap: distance("diff_pair_gap"),
            diff_pair_via_gap: distance("diff_pair_via_gap"),
            via_stack,
            tuning_profile: class["tuning_profile"].as_str().map(String::from),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// What KiCad did with a netclass change on a board it holds.
enum NetclassIpcOutcome {
    /// A fresh read returned the class as intended; `changed` is false when
    /// it already held it and nothing was sent.
    Applied {
        stored: serde_json::Value,
        updated: bool,
        changed: bool,
    },
    /// Copperpour refused before sending anything.
    Refused(CallToolResult),
    /// KiCad accepted the change, but a fresh read did not return it, or failed.
    Uncertain { reason: String },
}

/// The change [`handle_create_netclass`] makes in the project file, made in
/// the project KiCad holds: the same class, the same defaults on creation,
/// the same refusals, with KiCad's classes in place of the file's.
fn set_netclass_over_ipc(
    client: &copperpour_ipc::client::KiCadIpcClient,
    board_path: &Path,
    name: &str,
    args: &serde_json::Value,
) -> anyhow::Result<NetclassIpcOutcome> {
    // The file write completes a Default left incomplete, and KiCad 10 reads
    // neither its microvia sizes nor its line style from `SetNetClasses`
    // (`NETCLASS::Deserialize`), so that repair cannot be made here.
    if name == DEFAULT_CLASS_NAME {
        return Ok(NetclassIpcOutcome::Refused(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![board_path.display().to_string()],
            },
            "KiCad currently holds this board open, and this tool changes the Default netclass \
             only in the project file, which KiCad would overwrite on its next save: that write \
             completes a Default left incomplete, and KiCad 10 reads neither its microvia sizes \
             nor its line style from its API. Close the board in KiCad and retry, or change the \
             Default in Board Setup.",
        )));
    }
    let classes: Vec<serde_json::Value> = client
        .get_net_classes()?
        .iter()
        .map(class_from_kicad)
        .collect();
    let existing = classes.iter().find(|c| c["name"] == json!(name)).cloned();
    let mut intended = existing
        .clone()
        .unwrap_or_else(|| json!({ "name": name, "priority": -1 }));
    for (key, arg, default) in NETCLASS_FIELDS {
        let value = match existing {
            Some(_) => opt_f64(args, arg),
            None => opt_f64(args, arg).or(default),
        };
        if let Some(value) = value {
            // KiCad keeps whole nanometres.
            intended[key] = json!(nm_to_mm(mm_to_nm(value)));
        }
    }
    set_tuning_profile_of(&mut intended, args["tuning_profile"].as_str());
    if let Some(refusal) = refuse_impossible_dimensions(&intended, &effective_default(&classes)) {
        return Ok(NetclassIpcOutcome::Refused(refusal));
    }
    if existing.as_ref() == Some(&intended) {
        return Ok(NetclassIpcOutcome::Applied {
            stored: intended,
            updated: true,
            changed: false,
        });
    }
    client.merge_net_classes(vec![class_to_kicad(&intended)])?;
    // KiCad reports a cleared profile as none.
    if own_tuning_profile(&intended).is_none()
        && let Some(class) = intended.as_object_mut()
    {
        class.remove("tuning_profile");
    }
    Ok(match client.get_net_classes() {
        Ok(after) => match after
            .iter()
            .map(class_from_kicad)
            .find(|c| c["name"] == json!(name))
        {
            Some(stored) if stored == intended => NetclassIpcOutcome::Applied {
                stored,
                updated: existing.is_some(),
                changed: true,
            },
            Some(stored) => NetclassIpcOutcome::Uncertain {
                reason: format!("KiCad's class reads back as {stored}, not {intended}"),
            },
            None => NetclassIpcOutcome::Uncertain {
                reason: format!("KiCad's classes read back without '{name}'"),
            },
        },
        Err(error) => NetclassIpcOutcome::Uncertain {
            reason: format!("the classes could not be read back: {error:#}"),
        },
    })
}

/// The answer to a class KiCad holds as intended, in the file road's keys.
fn applied_in_kicad(
    name: &str,
    pro: &Path,
    stored: &serde_json::Value,
    updated: bool,
    changed: bool,
) -> CallToolResult {
    let note = if changed {
        "KiCad holds the class and writes it to the project file when it saves the board or \
         the PCB Editor closes; until then get_netclasses, which reads that file, does not \
         show the change. assign_net_to_class needs the board closed."
    } else {
        "KiCad already holds the class with these values; nothing was sent."
    };
    CallToolResult::json(&json!({
        "created_netclass": name,
        "updated_existing": updated,
        "is_default": false,
        "clearance": stored["clearance"], "trace_width": stored["track_width"],
        "via_drill": stored["via_drill"], "via_diameter": stored["via_diameter"],
        "diff_pair_width": stored["diff_pair_width"], "diff_pair_gap": stored["diff_pair_gap"],
        "diff_pair_via_gap": stored["diff_pair_via_gap"],
        "tuning_profile": own_tuning_profile(stored),
        "file": pro.display().to_string(),
        "source": "ipc",
        "saved": false,
        "note": note
    }))
}

pub(super) async fn handle_create_netclass(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    // Held to the schema's bound on a direct call too, before the guard as
    // every argument error is: KiCad 10.0.6's loader takes zero or a negative
    // as given (`net_settings.cpp:44-51`).
    for arg in ["diff_pair_width", "diff_pair_gap", "diff_pair_via_gap"] {
        if let Err(refusal) = opt_positive_f64(args, arg) {
            return Ok(refusal);
        }
    }
    let name = match require_str(args, "name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let profile = match opt_string(args, "tuning_profile") {
        Ok(profile) => profile,
        Err(refusal) => return Ok(refusal),
    };
    // On both roads: pcbnew writes the classes it holds into the project file
    // on closing only when that file exists (`pcbnew_config.cpp:191`, 10.0.8).
    let pro = project_settings_path(&board_path);
    if !pro.exists() {
        return Ok(missing_project_file(&pro));
    }
    let named = profile.as_deref().filter(|profile| !profile.is_empty());
    if let Some(named) = named {
        let (_, _, settings) = match load_project_settings(&board_path)? {
            Ok(v) => v,
            Err(refusal) => return Ok(refusal),
        };
        if let Some(refusal) = refuse_unknown_profile(&settings, named, &pro) {
            return Ok(refusal);
        }
    }
    let live = (board_path.clone(), name.clone(), args.clone());
    let write = attempt_ipc_write_in(ctx, &board_path, "netclass change", move |client, _| {
        set_netclass_over_ipc(client, &live.0, &live.1, &live.2)
    });
    let fallback = match write.await? {
        BoardWrite::Ipc(NetclassIpcOutcome::Applied {
            stored,
            updated,
            changed,
        }) => return Ok(applied_in_kicad(&name, &pro, &stored, updated, changed)),
        BoardWrite::Ipc(NetclassIpcOutcome::Refused(refusal)) | BoardWrite::Refused(refusal) => {
            return Ok(refusal);
        }
        BoardWrite::Ipc(NetclassIpcOutcome::Uncertain { reason }) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: "create_netclass".to_string(),
                    path: pro.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "KiCad accepted the change to netclass '{name}', but {reason}. Inspect the \
                     class in KiCad's Board Setup before retrying."
                ),
            ));
        }
        BoardWrite::File(reason) => reason,
    };
    // KiCad is unreachable here, or its PCB Editor holds another board, and
    // an Eeschema may still hold this project: it rewrites the project file
    // from its own copy when it saves (mixelpixx/Konnect#804).
    if let Some(refusal) =
        crate::tools::pcb_board::refuse_if_project_locked_by_kicad(&pro, "netclass change")
    {
        return Ok(refusal);
    }
    // Only the Default must be complete. Every other class may stay sparse.
    let is_default = name == DEFAULT_CLASS_NAME;

    let (pro, read, mut settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    // Against this read too: the profile may have gone since the first.
    if let Some(named) = named
        && let Some(refusal) = refuse_unknown_profile(&settings, named, &pro)
            .or_else(|| refuse_profile_a_migration_drops(&settings))
    {
        return Ok(refusal);
    }

    let net_settings = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: top level is not a JSON object", pro.display()))?
        .entry("net_settings")
        .or_insert_with(
            || json!({ "classes": [], "meta": { "version": 5 }, "netclass_patterns": [] }),
        );
    let classes = net_settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: net_settings is not an object", pro.display()))?
        .entry("classes")
        .or_insert_with(|| json!([]));
    let classes = classes.as_array_mut().ok_or_else(|| {
        anyhow::anyhow!("{}: net_settings.classes is not an array", pro.display())
    })?;

    // KiCad keys classes by name; a second entry with the same name is
    // undefined in its dialog, so an existing class is updated in place.
    let mut changed = true;
    let mut backfilled: Vec<String> = Vec::new();
    let updated = if let Some(class) = classes.iter_mut().find(|c| c["name"] == json!(name)) {
        let before = class.clone();
        for (key, arg, _) in NETCLASS_FIELDS {
            if let Some(value) = opt_f64(args, arg) {
                class[key] = json!(value);
            }
        }
        set_tuning_profile_of(class, profile.as_deref());
        // KiCad backfills from the Default, never into it, so a Default left
        // incomplete by an older Copperpour can only be repaired here. Absent
        // keys only: overwriting one already set is #220.
        if is_default {
            let complete = kicad_default_class();
            let seeded = complete
                .as_object()
                .expect("kicad_default_class builds an object");
            let class = class.as_object_mut().ok_or_else(|| {
                anyhow::anyhow!("{}: netclass '{name}' is not an object", pro.display())
            })?;
            for (key, value) in seeded {
                if class.get(key).is_none_or(|v| v.is_null()) {
                    class.insert(key.clone(), value.clone());
                    backfilled.push(key.clone());
                }
            }
        }
        changed = *class != before;
        true
    } else if is_default {
        // A partial write here erases KiCad's values rather than falling back
        // to them, so start from the full set.
        let mut class = kicad_default_class();
        class["name"] = json!(name);
        for (key, arg, _) in NETCLASS_FIELDS {
            if let Some(value) = opt_f64(args, arg) {
                class[key] = json!(value);
            }
        }
        set_tuning_profile_of(&mut class, profile.as_deref());
        classes.push(class);
        false
    } else {
        // Sparse on purpose: a key omitted here resolves from the Default, so
        // writing the full set would sever that inheritance. -1 is what
        // KiCad's constructor gives every non-default class.
        let mut class = json!({ "name": name, "priority": -1 });
        for (key, arg, default) in NETCLASS_FIELDS {
            if let Some(value) = opt_f64(args, arg).or(default) {
                class[key] = json!(value);
            }
        }
        set_tuning_profile_of(&mut class, profile.as_deref());
        classes.push(class);
        false
    };
    // Report the class as it now stands rather than the arguments that came
    // in: on an update most of it was never named by the caller.
    let stored = classes
        .iter()
        .find(|c| c["name"] == json!(name))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(refusal) = refuse_impossible_dimensions(&stored, &effective_default(classes)) {
        return Ok(refusal);
    }
    // Naming no value at all leaves the class exactly as it was, and so does
    // passing the values it already holds. Saving anyway would rewrite the
    // whole project file — the serialiser re-emits the document rather than
    // patching it — for a call that decided nothing.
    if changed
        && let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
            &pro,
            "create_netclass",
            &read,
            &settings,
        )?
    {
        return Ok(refusal);
    }

    let note = if backfilled.is_empty() {
        "Netclasses live in the project file; assign nets with assign_net_to_class. \
         KiCad reads the change on next project open."
            .to_string()
    } else {
        format!(
            "Repaired an incomplete Default netclass by adding {}. A Default missing \
             wire_width stops Eeschema placing junctions anywhere in the project; \
             reopen the project in KiCad to pick the change up. Netclasses live in the \
             project file; assign nets with assign_net_to_class.",
            backfilled.join(", ")
        )
    };
    Ok(CallToolResult::json(&json!({
        "created_netclass": name,
        "updated_existing": updated,
        "is_default": is_default,
        "clearance": stored["clearance"], "trace_width": stored["track_width"],
        "via_drill": stored["via_drill"], "via_diameter": stored["via_diameter"],
        "diff_pair_width": stored["diff_pair_width"], "diff_pair_gap": stored["diff_pair_gap"],
        "diff_pair_via_gap": stored["diff_pair_via_gap"],
        "tuning_profile": own_tuning_profile(&stored),
        "file": pro.display().to_string(),
        "source": "file",
        "saved": true,
        "fallback_reason": fallback.evidence(),
        "note": note
    })))
}

/// KiCad empties every class's profile when it loads net settings older than
/// version 5 (`net_settings.cpp:486-498`).
fn refuse_profile_a_migration_drops(settings: &serde_json::Value) -> Option<CallToolResult> {
    let version = settings["net_settings"]["meta"]["version"].as_i64()?;
    if version >= 5 {
        return None;
    }
    let reason = format!(
        "the project's net settings are version {version}, and KiCad drops a tuning profile \
         named in them when it upgrades them; save the project in KiCad first"
    );
    Some(CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "create_netclass".to_string(),
            reasons: vec![reason.clone()],
        },
        format!("Nothing was written: {reason}."),
    ))
}

/// What a key a named class omits resolves to. A Default in the file is the
/// whole fallback, holes included; KiCad's seeded one applies only when the
/// file has none.
fn effective_default(classes: &[serde_json::Value]) -> serde_json::Value {
    classes
        .iter()
        .find(|c| c["name"] == json!(DEFAULT_CLASS_NAME))
        .cloned()
        .unwrap_or_else(kicad_default_class)
}

/// Refuses a class whose track, clearance or via size cannot be built, as it
/// would stand once written: the caller's values over those it keeps or takes
/// on creation, and for a key it omits, the Default's. The inherited value is
/// only read, never written into the class.
fn refuse_impossible_dimensions(
    class: &serde_json::Value,
    default: &serde_json::Value,
) -> Option<CallToolResult> {
    let resolved = |key: &str| class.get(key).unwrap_or(&default[key]).as_f64();
    if let Some(width) = resolved("track_width").filter(|w| *w <= 0.0) {
        return Some(invalid_arg(
            "trace_width",
            format!(
                "the class would have a track width of {width} mm; it must be greater than zero"
            ),
        ));
    }
    if let Some(clearance) = resolved("clearance").filter(|c| *c < 0.0) {
        return Some(invalid_arg(
            "clearance",
            format!("the class would have a clearance of {clearance} mm; it must not be negative"),
        ));
    }
    match (resolved("via_drill"), resolved("via_diameter")) {
        (Some(drill), Some(diameter)) if drill >= diameter => Some(invalid_arg(
            "via_drill",
            format!(
                "the class would have a {drill} mm via drill in a {diameter} mm via; \
                 pass a smaller via_drill or a larger via_diameter"
            ),
        )),
        _ => None,
    }
}

/// KiCad's netclass patterns are wildcard expressions: `*` stands for any run
/// of characters including none, `?` for exactly one. A pattern carrying
/// neither is an exact name — which is the shape `assign_net_to_class` writes.
/// The shared matcher is iterative, so `*`-heavy patterns cannot exhaust the stack.
pub(crate) use copperpour_tool_api::tools::netclass_pattern::wildcard_matches;

/// The settings `create_netclass` writes and `get_netclasses` reports, as
/// (KiCad's key, this API's name, the value a *new* named class takes when the
/// caller says nothing). Reported per class so a caller can see what a class
/// holds before overwriting it — the gap that made #220 hard to review.
///
/// The defaults belong to creation only: folding them in before an update
/// turned "widen HV's track" into a silent reset of the clearance, drill and
/// via size the caller had tuned. The differential-pair settings have none, so
/// a new class leaves them unset and takes the Default's width and gap (#777).
///
/// A key absent from a named class means inheritance, not an unset value, so
/// these are reported resolved with `inherits` naming what came from the
/// Default (#326) — all but [`NOT_INHERITED`].
const NETCLASS_FIELDS: [(&str, &str, Option<f64>); 7] = [
    ("clearance", "clearance", Some(0.2)),
    ("track_width", "trace_width", Some(0.25)),
    ("via_drill", "via_drill", Some(0.4)),
    ("via_diameter", "via_diameter", Some(0.8)),
    ("diff_pair_width", "diff_pair_width", None),
    ("diff_pair_gap", "diff_pair_gap", None),
    ("diff_pair_via_gap", "diff_pair_via_gap", None),
];

/// Of the settings above, the one KiCad never fills from the Default:
/// `addMissingDefaults` has it commented out (`net_settings.cpp:1108-1114` in
/// KiCad 10.0.6), so a named class without its own has none.
const NOT_INHERITED: &str = "diff_pair_via_gap";

/// Every distinct net the saved board names, sorted.
///
/// Read with `collect_net_keys`, not `find_all("net")` — KiCad 10 writes no
/// top-level net table at all, so a direct-children scan finds zero nets on
/// every current board and every pattern would match nothing.
fn saved_net_names(board_path: &std::path::Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(board_path)
        .map_err(|e| format!("board could not be read ({e})"))?;
    let tree = copperpour_sexp::parse_sexp(&text)
        .map_err(|e| format!("board could not be parsed ({e})"))?;
    let mut names: Vec<String> = copperpour_sexp::net::collect_net_keys(&tree)
        .into_iter()
        .collect();
    names.sort();
    Ok(names)
}

pub(super) async fn handle_get_netclasses(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let (pro, _, settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    let classes = settings["net_settings"]["classes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let patterns = settings["net_settings"]["netclass_patterns"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    // Only the board nets have two possible sources. Definitions and patterns
    // are project-file facts KiCad's IPC API has no complete equivalent for, so
    // they are read from `.kicad_pro` either way and reported as such.
    let observation =
        board_source::read_board(ctx, &board_path, source, "net list", |client, document| {
            client.get_nets_in(document)
        })
        .await?;
    let (net_names, nets_source, nets_note, evidence) = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Live(nets) => {
            // KiCad reports the unconnected pseudo-net as an empty name. It is
            // not a net a user has, and the saved-file reader drops it too.
            let mut names: Vec<String> = nets
                .into_iter()
                .map(|net| net.name)
                .filter(|name| !name.is_empty())
                .collect();
            names.sort();
            names.dedup();
            (
                names,
                board_source::FROM_IPC,
                "live board in KiCad, read over its IPC API; unsaved edits are included"
                    .to_string(),
                board_source::live_evidence(),
            )
        }
        board_source::BoardRead::Saved(why) => {
            let (names, source, note) = match saved_net_names(&board_path) {
                Ok(names) => (
                    names,
                    board_source::FROM_SAVED_BOARD,
                    format!("board file as last saved. {}", why.detail()),
                ),
                Err(reason) => (
                    Vec::new(),
                    board_source::FROM_UNAVAILABLE,
                    format!("{reason}; saved board nets unavailable. {}", why.detail()),
                ),
            };
            let mut evidence = why.evidence();
            if source == board_source::FROM_UNAVAILABLE {
                evidence["board_state"] = json!(source);
                evidence["detail"] = json!(note);
            }
            (names, source, note, evidence)
        }
    };
    // Without a readable board the nets are unknown, not absent: the patterns
    // below that fit none of them are reported as null rather than all of them.
    let nets_readable = nets_source != board_source::FROM_UNAVAILABLE;
    let match_source = if nets_readable {
        board_source::FROM_DERIVED
    } else {
        board_source::FROM_UNAVAILABLE
    };

    let seeded = kicad_default_class();
    let effective_default = effective_default(&classes);

    let mut out = Vec::new();
    for class in &classes {
        let name = class["name"].as_str().unwrap_or_default().to_string();
        // KiCad's own fallback class. Its clearance explains DRC results that
        // no explicit class accounts for, so it is reported, not filtered.
        let is_default = name == "Default";

        let mine: Vec<&serde_json::Value> = patterns
            .iter()
            .filter(|p| p["netclass"].as_str() == Some(name.as_str()))
            .collect();
        let pattern_strings: Vec<String> = mine
            .iter()
            .filter_map(|p| p["pattern"].as_str().map(String::from))
            .collect();

        let mut matched: Vec<String> = net_names
            .iter()
            .filter(|net| pattern_strings.iter().any(|pat| wildcard_matches(pat, net)))
            .cloned()
            .collect();
        matched.sort();
        matched.dedup();

        let mut entry = json!({
            "name": name,
            "is_default": is_default,
            "priority": class["priority"],
            "patterns": pattern_strings,
            "matched_nets": matched,
        });
        let mut inherits: Vec<&str> = Vec::new();
        for (key, api, _) in NETCLASS_FIELDS {
            let own = class.get(key).filter(|v| !v.is_null());
            entry[api] = match own {
                Some(value) => value.clone(),
                None if !is_default && key != NOT_INHERITED => {
                    let inherited = effective_default[key].clone();
                    if !inherited.is_null() {
                        inherits.push(api);
                    }
                    inherited
                }
                None => serde_json::Value::Null,
            };
        }
        // KiCad gives a class without a profile the Default's
        // (`net_settings.cpp:1130-1136`).
        let own = own_tuning_profile(class);
        let profile = own.or(own_tuning_profile(&effective_default));
        if own.is_none() && profile.is_some() {
            inherits.push("tuning_profile");
        }
        entry["tuning_profile"] = json!(profile);
        entry["inherits"] = json!(inherits);

        // Nothing backfills the Default, so a key missing here is missing
        // project-wide — and KiCad reports none of it.
        if is_default {
            let missing: Vec<&str> = seeded
                .as_object()
                .expect("kicad_default_class builds an object")
                .keys()
                .filter(|key| class.get(*key).is_none_or(|v| v.is_null()))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                entry["note"] = json!(
                    "Incomplete Default: KiCad resolves these from nothing. Repair with \
                     create_netclass(name=\"Default\")."
                );
            }
            entry["missing_fields"] = json!(missing);
        }
        out.push(entry);
    }

    // A pattern naming a class that does not exist does nothing in KiCad, and
    // is invisible in its dialog. Surfacing it here is the whole point of a
    // read tool: it is the state assign_net_to_class refuses to create but a
    // hand-edited or third-party project file can still hold.
    let orphan_patterns: Vec<serde_json::Value> = patterns
        .iter()
        .filter(|p| {
            let target = p["netclass"].as_str().unwrap_or_default();
            !classes.iter().any(|c| c["name"] == json!(target))
        })
        .cloned()
        .collect();

    // A pattern whose class exists but fits no net on the board is just as
    // silent in KiCad: the class governs nothing, and the dialog shows the
    // pattern beside the others. It is the usual trace of a renamed net, a
    // pattern written for another board, or a glob that never fitted the
    // net's real name. Until now the caller had to subtract `matched_nets`
    // from `patterns` by hand, and a class with three patterns and five nets
    // does not even say which pattern is the idle one. Reported in the shape
    // of the file, like `orphan_patterns`; a pattern with no class is an
    // orphan, not unmatched, so each is listed once. Without a readable board
    // the answer is unknown, and the field says so with null rather than an
    // empty list that would claim every pattern matched.
    let unmatched_patterns: serde_json::Value = if nets_readable {
        json!(
            patterns
                .iter()
                .filter(|p| {
                    let target = p["netclass"].as_str().unwrap_or_default();
                    let class_exists = classes.iter().any(|c| c["name"] == json!(target));
                    class_exists
                        && p["pattern"].as_str().is_some_and(|pat| {
                            !net_names.iter().any(|net| wildcard_matches(pat, net))
                        })
                })
                .cloned()
                .collect::<Vec<_>>()
        )
    } else {
        serde_json::Value::Null
    };

    // Netclass membership is many-to-many: KiCad forms an aggregate class per
    // net, taking each property from the highest-priority class that sets it,
    // with Default filling what is left. Naming one winning class per net
    // would be a fiction, so the mapping is reported as it is.
    let mut body = json!({
        "file": pro.display().to_string(),
        "count": out.len(),
        "netclasses": out,
        "nets_on_board": net_names.len(),
        "nets_source": nets_note,
        "orphan_patterns": orphan_patterns,
        "unmatched_patterns": unmatched_patterns,
        "note": "A net can match several classes; KiCad then takes each property from the \
                 highest-priority class that sets it and falls back to Default. Lower \
                 priority numbers rank higher.",
    });
    board_source::provenance(
        &mut body,
        json!({
            "definitions": board_source::FROM_PROJECT_FILE,
            "patterns": board_source::FROM_PROJECT_FILE,
            "board_nets": nets_source,
            "matched_nets": match_source,
            "unmatched_patterns": match_source,
        }),
        evidence,
    );
    Ok(CallToolResult::json(&body))
}

pub(super) async fn handle_assign_net_to_class(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let netclass = match require_str(args, "netclass") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if let Some(refusal) =
        refuse_while_kicad_holds_the_project(ctx, &board_path, "netclass change").await?
    {
        return Ok(refusal);
    }

    let (pro, read, mut settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    // The class must exist — a pattern naming an unknown class silently does
    // nothing in KiCad, which is exactly the failure shape #190 removed.
    let net_settings = &settings["net_settings"];
    let classes = &net_settings["classes"];
    let known: Vec<&str> = classes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|class| class["name"].as_str())
        .collect();
    if !known.contains(&netclass.as_str()) {
        let message = format!(
            "Netclass '{}' not found in {} — available: {}. Create it with create_netclass.",
            netclass,
            pro.display(),
            if known.is_empty() {
                "(none)".to_string()
            } else {
                known.join(", ")
            }
        );
        use serde_json::Value::{Array, Null, Object};
        if matches!(
            (&settings, net_settings, classes),
            (Object(_), Object(_) | Null, Array(_) | Null)
        ) {
            return Ok(stale_routing_target(
                format!("netclass {netclass}"),
                message,
            ));
        }
        // With an unexpected project shape, an empty list does not prove the class is absent.
        return Ok(crate::tools::handler_error_result(message));
    }

    // Membership is a netclass_patterns entry; the exact net name is a valid
    // pattern. One pattern maps to one class, so a re-assignment moves the
    // entry rather than adding a competing one.
    let patterns = settings["net_settings"]
        .as_object_mut()
        .expect("checked above")
        .entry("netclass_patterns")
        .or_insert_with(|| json!([]));
    let patterns = patterns.as_array_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "{}: net_settings.netclass_patterns is not an array",
            pro.display()
        )
    })?;

    let mut previous_class: Option<String> = None;
    if let Some(entry) = patterns
        .iter_mut()
        .find(|p| p["pattern"] == json!(net_name))
    {
        if entry["netclass"] == json!(netclass) {
            return Ok(CallToolResult::json(&json!({
                "already_assigned": true,
                "net_name": net_name,
                "netclass": netclass,
                "file": pro.display().to_string()
            })));
        }
        previous_class = entry["netclass"].as_str().map(String::from);
        entry["netclass"] = json!(netclass);
    } else {
        patterns.push(json!({ "netclass": netclass, "pattern": net_name }));
    }
    if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
        &pro,
        "assign_net_to_class",
        &read,
        &settings,
    )? {
        return Ok(refusal);
    }

    Ok(CallToolResult::json(&json!({
        "assigned": true,
        "net_name": net_name,
        "netclass": netclass,
        "previous_class": previous_class,
        "file": pro.display().to_string()
    })))
}

/// Deletes as KiCad 10.0.6's Board Setup does. A class's patterns are kept and
/// pointed at the Default (`panel_setup_netclasses.cpp:753-780`): a pattern
/// naming a class that is gone resolves to an implicit class, which DRC rules
/// still match by name (`net_settings.cpp:750-769`). A pattern goes as its own
/// row does (`panel_setup_netclasses.cpp:827-834`).
pub(super) async fn handle_delete_netclass(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let target = match (opt_str(args, "name"), opt_str(args, "pattern")) {
        (Some(name), None) => Deletion::Class(name),
        (None, Some(pattern)) => Deletion::Pattern(pattern),
        (None, None) => return Ok(invalid_arg("name", "give name or pattern")),
        (Some(_), Some(_)) => return Ok(invalid_arg("pattern", "give name or pattern, not both")),
    };
    let netclass = opt_str(args, "netclass");
    if netclass.is_some() && matches!(target, Deletion::Class(_)) {
        return Ok(invalid_arg("netclass", "give it only with pattern"));
    }
    if matches!(target, Deletion::Class(DEFAULT_CLASS_NAME)) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "name".to_string(),
                reason: "the Default netclass cannot be deleted".to_string(),
            },
            "The default net class is required: every other class falls back to it, so \
             KiCad's Board Setup refuses to delete it too.",
        ));
    }
    if let Some(refusal) =
        refuse_while_kicad_holds_the_project(ctx, &board_path, "netclass change").await?
    {
        return Ok(refusal);
    }

    let (pro, read, mut settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let net_settings = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: top level is not a JSON object", pro.display()))?
        .entry("net_settings")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: net_settings is not an object", pro.display()))?;
    let deleted = match target {
        Deletion::Class(name) => delete_class(net_settings, name, &pro)?,
        Deletion::Pattern(pattern) => delete_pattern(net_settings, pattern, netclass, &pro)?,
    };
    let mut body = match deleted {
        Ok(body) => body,
        Err(refusal) => return Ok(refusal),
    };
    if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
        &pro,
        "delete_netclass",
        &read,
        &settings,
    )? {
        return Ok(refusal);
    }

    body["file"] = json!(pro.display().to_string());
    Ok(CallToolResult::json(&body))
}

/// What one `delete_netclass` call removes.
enum Deletion<'a> {
    Class(&'a str),
    Pattern(&'a str),
}

/// `netclass_patterns` as KiCad writes it, an array; none when absent or null.
fn netclass_patterns_mut<'a>(
    net_settings: &'a mut serde_json::Map<String, serde_json::Value>,
    pro: &Path,
) -> anyhow::Result<Option<&'a mut Vec<serde_json::Value>>> {
    match net_settings.get_mut("netclass_patterns") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(patterns) => patterns.as_array_mut().map(Some).ok_or_else(|| {
            anyhow::anyhow!(
                "{}: net_settings.netclass_patterns is not an array",
                pro.display()
            )
        }),
    }
}

/// Removes the class and points its patterns at the Default. The nets that
/// eeschema's label cache, `netclass_assignments`, gives the class are
/// reported and the cache left as it is: eeschema rebuilds it from the
/// schematic's labels on every save.
fn delete_class(
    net_settings: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    pro: &Path,
) -> anyhow::Result<Result<serde_json::Value, CallToolResult>> {
    {
        let mut empty = Vec::new();
        let classes = match net_settings.get_mut("classes") {
            None | Some(serde_json::Value::Null) => &mut empty,
            Some(classes) => classes.as_array_mut().ok_or_else(|| {
                anyhow::anyhow!("{}: net_settings.classes is not an array", pro.display())
            })?,
        };
        if !classes.iter().any(|c| c["name"] == json!(name)) {
            let known: Vec<&str> = classes.iter().filter_map(|c| c["name"].as_str()).collect();
            let message = format!(
                "Netclass '{}' not found in {} — available: {}.",
                name,
                pro.display(),
                if known.is_empty() {
                    "(none)".to_string()
                } else {
                    known.join(", ")
                }
            );
            return Ok(Err(stale_routing_target(
                format!("netclass {name}"),
                message,
            )));
        }
        classes.retain(|c| c["name"] != json!(name));
    }

    let mut moved: Vec<String> = Vec::new();
    if let Some(patterns) = netclass_patterns_mut(net_settings, pro)? {
        // Board Setup saves through `addSinglePatternAssignment`, which drops an
        // exact duplicate (`net_settings.cpp:602-615`), so a moved pattern the
        // Default already holds is one entry, not two.
        let mut on_default: HashSet<String> = patterns
            .iter()
            .filter(|p| p["netclass"] == json!(DEFAULT_CLASS_NAME))
            .filter_map(|p| p["pattern"].as_str().map(String::from))
            .collect();
        patterns.retain_mut(|entry| {
            if entry["netclass"] != json!(name) {
                return true;
            }
            entry["netclass"] = json!(DEFAULT_CLASS_NAME);
            let Some(text) = entry["pattern"].as_str().map(String::from) else {
                return true;
            };
            if !moved.contains(&text) {
                moved.push(text.clone());
            }
            on_default.insert(text)
        });
    }
    let label_nets: Vec<String> = net_settings
        .get("netclass_assignments")
        .and_then(|a| a.as_object())
        .map(|a| {
            a.iter()
                .filter(|(_, classes)| match classes {
                    serde_json::Value::Array(c) => c.contains(&json!(name)),
                    // One class per net before net_settings schema 4, as KiCad
                    // migrates it (`net_settings.cpp:460-476`).
                    serde_json::Value::String(c) => c == name,
                    _ => false,
                })
                .map(|(net, _)| net.clone())
                .collect()
        })
        .unwrap_or_default();

    let note = if label_nets.is_empty() {
        "KiCad reads the change on next project open. run_erc reports any schematic \
         netclass label still naming the class as undefined_netclass."
            .to_string()
    } else {
        format!(
            "Netclass labels gave '{name}' to {} net(s) when eeschema last saved \
             (netclass_assignments). While a label names it, KiCad keeps the name as a \
             class with no settings of its own, which DRC rules still match. The labels \
             are not edited: run_erc lists each as undefined_netclass.",
            label_nets.len()
        )
    };
    Ok(Ok(json!({
        "deleted_netclass": name,
        "patterns_moved_to_default": moved,
        "label_assigned_nets": label_nets,
        "note": note
    })))
}

/// Removes the entries whose text is exactly `pattern`, of the one class that
/// holds it or of `netclass`. KiCad drops an exact duplicate when it loads the
/// file, so every copy of the entry goes.
fn delete_pattern(
    net_settings: &mut serde_json::Map<String, serde_json::Value>,
    pattern: &str,
    netclass: Option<&str>,
    pro: &Path,
) -> anyhow::Result<Result<serde_json::Value, CallToolResult>> {
    let mut empty = Vec::new();
    let patterns = netclass_patterns_mut(net_settings, pro)?.unwrap_or(&mut empty);
    let mut holders: Vec<String> = patterns
        .iter()
        .filter(|p| p["pattern"] == json!(pattern))
        .filter_map(|p| p["netclass"].as_str().map(String::from))
        .collect();
    holders.sort();
    holders.dedup();
    if holders.is_empty() {
        let mut held: Vec<&str> = patterns
            .iter()
            .filter_map(|p| p["pattern"].as_str())
            .collect();
        held.sort();
        held.dedup();
        let message = format!(
            "Pattern '{}' not found in {} — patterns: {}.",
            pattern,
            pro.display(),
            if held.is_empty() {
                "(none)".to_string()
            } else {
                held.join(", ")
            }
        );
        return Ok(Err(stale_routing_target(
            format!("pattern {pattern}"),
            message,
        )));
    }
    let class = match netclass {
        Some(class) if holders.iter().any(|h| h == class) => class.to_string(),
        Some(class) => {
            let message = format!(
                "Pattern '{}' is not assigned to '{}' in {} — it is assigned to: {}.",
                pattern,
                class,
                pro.display(),
                holders.join(", ")
            );
            return Ok(Err(stale_routing_target(
                format!("pattern {pattern} on netclass {class}"),
                message,
            )));
        }
        None if holders.len() > 1 => {
            let message = format!(
                "Pattern '{}' is assigned to {} in {}; name the class whose entry goes \
                 with netclass.",
                pattern,
                holders.join(", "),
                pro.display()
            );
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: pattern.to_string(),
                    candidates: holders,
                },
                message,
            )));
        }
        None => holders.remove(0),
    };
    patterns.retain(|p| !(p["pattern"] == json!(pattern) && p["netclass"] == json!(class)));
    Ok(Ok(json!({ "deleted_pattern": pattern, "netclass": class })))
}

#[cfg(test)]
#[path = "tests/netclass_tests.rs"]
mod netclass_tests;
