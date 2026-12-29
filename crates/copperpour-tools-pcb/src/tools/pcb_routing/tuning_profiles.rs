//! Tuning profiles in `<project>.kicad_pro`, which give KiCad's length and skew
//! rules in ps their delays. The section's form and units are KiCad 10.0.8's
//! (`common/project/tuning_profiles.cpp`).

use super::netclasses::{refuse_while_kicad_holds_the_project, stale_routing_target};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::board_source;
use crate::tools::{
    ToolContext, get_path, invalid_arg, malformed_file_refusal, opt_bool_flag,
    read_file_or_refusal, require_str,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SECTION: &str = "tuning_profiles";
const LIST: &str = "tuning_profiles_impedance_geometric";
const SCHEMA_VERSION: i64 = 0;
/// A reference layer that is not set.
const NO_LAYER: &str = "UNDEFINED";

/// KiCad keeps a delay in attoseconds (per mm along a track) and a length in
/// nanometres, so every stored integer is a millionth of its ps or mm.
const PER_UNIT: f64 = 1e6;
/// The largest value KiCad's `int` holds, in ps or mm.
pub(super) const MAX_VALUE: f64 = i32::MAX as f64 / PER_UNIT;

fn to_stored(value: f64, field: &str) -> Result<i32, CallToolResult> {
    let scaled = (value * PER_UNIT).round();
    if value < 0.0 || scaled > f64::from(i32::MAX) {
        return Err(invalid_arg(
            field,
            format!("{value} is outside 0 to {MAX_VALUE}"),
        ));
    }
    Ok(scaled as i32)
}

fn from_stored(value: &Value) -> Value {
    json!(value.as_i64().map(|stored| stored as f64 / PER_UNIT))
}

#[derive(Deserialize)]
struct LayerArg {
    layer: String,
    delay_ps_per_mm: f64,
    #[serde(default)]
    width_mm: f64,
    #[serde(default)]
    gap_mm: f64,
    top_reference: Option<String>,
    bottom_reference: Option<String>,
}

#[derive(Deserialize)]
struct OverrideArg {
    signal_from: String,
    signal_to: String,
    via_from: String,
    via_to: String,
    delay_ps: f64,
}

fn list_arg<T: serde::de::DeserializeOwned>(
    args: &Value,
    key: &str,
) -> Result<Vec<T>, CallToolResult> {
    Vec::deserialize(&args[key]).map_err(|error| invalid_arg(key, error.to_string()))
}

fn number_arg(args: &Value, key: &str) -> Result<f64, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(0.0),
        value => value
            .as_f64()
            .filter(|number| *number >= 0.0)
            .ok_or_else(|| invalid_arg(key, "must be a number, zero or more")),
    }
}

fn entries<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The profiles KiCad loads: it skips one without a name.
fn profiles(settings: &Value) -> impl Iterator<Item = &Value> {
    entries(&settings[SECTION], LIST)
        .iter()
        .filter(|profile| profile["profile_name"].is_string())
}

fn profile_names(settings: &Value) -> Vec<&str> {
    profiles(settings)
        .filter_map(|profile| profile["profile_name"].as_str())
        .collect()
}

/// The classes that name a profile, as (class, profile).
fn named_by_classes(settings: &Value) -> impl Iterator<Item = (&str, &str)> {
    entries(&settings["net_settings"], "classes")
        .iter()
        .filter_map(|class| Some((class["name"].as_str()?, class["tuning_profile"].as_str()?)))
        .filter(|(_, profile)| !profile.is_empty())
}

pub(super) fn refuse_unknown_profile(
    settings: &Value,
    name: &str,
    pro: &Path,
) -> Option<CallToolResult> {
    let known = profile_names(settings);
    if known.contains(&name) {
        return None;
    }
    let known = if known.is_empty() {
        "(none)".to_string()
    } else {
        known.join(", ")
    };
    Some(stale_routing_target(
        format!("tuning profile {name}"),
        format!(
            "Tuning profile '{name}' not found in {} — available: {known}. Create it with \
             set_tuning_profile, or save the project in KiCad if Board Setup holds it unsaved.",
            pro.display()
        ),
    ))
}

/// Refuses a section this code does not know, or a name that does not pick one
/// profile.
fn refuse_unwritable(settings: &Value, name: &str, operation: &str) -> Option<CallToolResult> {
    let reason = if settings[SECTION]["meta"]["version"]
        .as_i64()
        .is_some_and(|version| version > SCHEMA_VERSION)
    {
        "the project's tuning profiles are in a newer form than KiCad 10's, the one this server \
         writes"
            .to_string()
    } else if profile_names(settings)
        .iter()
        .filter(|held| **held == name)
        .count()
        > 1
    {
        format!("two tuning profiles are named '{name}'; rename one in Board Setup")
    } else {
        return None;
    };
    Some(CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons: vec![reason.clone()],
        },
        format!("Nothing was written: {reason}."),
    ))
}

/// The board's project file, its text and what it holds.
fn read_project(
    board: &Path,
    action: &str,
) -> anyhow::Result<Result<(PathBuf, String, Value), CallToolResult>> {
    let pro = board.with_extension("kicad_pro");
    let text = match read_file_or_refusal(&pro, "Project file", action)? {
        Ok(text) => text,
        Err(refusal) => return Ok(Err(refusal)),
    };
    Ok(match serde_json::from_str(&text) {
        Ok(settings) => Ok((pro, text, settings)),
        Err(error) => Err(malformed_file_refusal(&pro, action, error.to_string())),
    })
}

fn copper_layers(
    board: &Path,
    action: &str,
) -> anyhow::Result<Result<Vec<String>, CallToolResult>> {
    let text = match read_file_or_refusal(board, "Board file", action)? {
        Ok(text) => text,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let tree = match copperpour_sexp::parse_sexp(&text) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(Err(malformed_file_refusal(
                board,
                action,
                error.to_string(),
            )));
        }
    };
    Ok(Ok(copperpour_sexp::layers::copper(
        &copperpour_sexp::layers::layers(&tree),
    )
    .into_iter()
    .map(|layer| layer.name.clone())
    .collect()))
}

/// How far down the stack a copper layer lies. KiCad looks an override up with
/// the upper layer of each pair as `from`.
fn depth(layer: &str) -> u32 {
    match layer {
        "F.Cu" => 0,
        "B.Cu" => u32::MAX,
        inner => inner
            .trim_start_matches("In")
            .trim_end_matches(".Cu")
            .parse()
            .unwrap_or_default(),
    }
}

/// A stored profile in this API's names and units.
fn view(profile: &Value, settings: &Value, copper: &[String]) -> Value {
    let name = profile["profile_name"].as_str().unwrap_or_default();
    let stored = entries(profile, "layer_entries");
    let layers: Vec<Value> = stored
        .iter()
        .map(|entry| {
            let mut layer = json!({
                "layer": entry["signal_layer"],
                "delay_ps_per_mm": from_stored(&entry["delay"]),
                "width_mm": from_stored(&entry["width"]),
                "gap_mm": from_stored(&entry["diff_pair_gap"]),
            });
            for (shown, key) in [
                ("top_reference", "top_reference_layer"),
                ("bottom_reference", "bottom_reference_layer"),
            ] {
                if entry[key].as_str().is_some_and(|held| held != NO_LAYER) {
                    layer[shown] = entry[key].clone();
                }
            }
            layer
        })
        .collect();
    let overrides: Vec<Value> = entries(profile, "via_overrides")
        .iter()
        .map(|entry| {
            json!({
                "signal_from": entry["signal_layer_from"],
                "signal_to": entry["signal_layer_to"],
                "via_from": entry["via_layer_from"],
                "via_to": entry["via_layer_to"],
                "delay_ps": from_stored(&entry["delay"]),
            })
        })
        .collect();
    // KiCad counts no delay at all with the time domain off (`GetDelay`).
    let time_domain = profile["enable_time_domain_tuning"] == json!(true);
    let without_delay: Vec<&String> = copper
        .iter()
        .filter(|layer| {
            !time_domain
                || !stored.iter().any(|entry| {
                    entry["signal_layer"] == json!(layer)
                        && entry["delay"].as_i64().is_some_and(|delay| delay > 0)
                })
        })
        .collect();
    let netclasses: Vec<&str> = named_by_classes(settings)
        .filter(|(_, profile)| *profile == name)
        .map(|(class, _)| class)
        .collect();
    json!({
        "name": name,
        "type": match profile["type"].as_i64() {
            Some(0) => Some("single"),
            Some(1) => Some("differential"),
            _ => None,
        },
        "target_impedance_ohm": profile["target_impedance"],
        "time_domain": profile["enable_time_domain_tuning"],
        "layers": layers,
        "via_delay_ps_per_mm": from_stored(&profile["via_prop_delay"]),
        "via_overrides": overrides,
        "netclasses": netclasses,
        "layers_without_delay": without_delay,
    })
}

pub(super) async fn handle_get_tuning_profiles(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let action = "Cannot read tuning profiles from";
    let (pro, _, settings) = match read_project(&board_path, action)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let copper = match copper_layers(&board_path, action)? {
        Ok(copper) => copper,
        Err(refusal) => return Ok(refusal),
    };
    let shown: Vec<Value> = profiles(&settings)
        .map(|profile| view(profile, &settings, &copper))
        .collect();
    let names = profile_names(&settings);
    let missing: Vec<Value> = named_by_classes(&settings)
        .filter(|(_, profile)| !names.contains(profile))
        .map(|(class, profile)| json!({ "netclass": class, "tuning_profile": profile }))
        .collect();
    Ok(CallToolResult::json(&json!({
        "profiles": shown,
        "missing": missing,
        "file": pro.display().to_string(),
        "source": board_source::FROM_PROJECT_FILE,
    })))
}

/// The keys KiCad finds a via override by.
const ENDS: [&str; 4] = [
    "signal_layer_from",
    "signal_layer_to",
    "via_layer_from",
    "via_layer_to",
];

/// `new` over the keys `old` holds, so that a key this server does not know
/// survives a replace.
fn overlaid(old: Option<&Value>, new: Value) -> Value {
    let mut merged = old.and_then(Value::as_object).cloned().unwrap_or_default();
    if let Value::Object(new) = new {
        merged.extend(new);
    }
    Value::Object(merged)
}

pub(super) async fn handle_set_tuning_profile(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    macro_rules! checked {
        ($value:expr) => {
            match $value {
                Ok(value) => value,
                Err(refusal) => return Ok(refusal),
            }
        };
    }
    let board_path = get_path(args, "board")?;
    let name = checked!(require_str(args, "name"));
    if name.is_empty() {
        return Ok(invalid_arg("name", "must not be empty"));
    }
    let differential = match checked!(require_str(args, "type")) {
        "single" => false,
        "differential" => true,
        _ => return Ok(invalid_arg("type", "must be single or differential")),
    };
    let layers: Vec<LayerArg> = checked!(list_arg(args, "layers"));
    let overrides: Vec<OverrideArg> = match args["via_overrides"] {
        Value::Null => Vec::new(),
        _ => checked!(list_arg(args, "via_overrides")),
    };
    let impedance = checked!(number_arg(args, "target_impedance_ohm"));
    let time_domain = checked!(opt_bool_flag(args, "time_domain")).unwrap_or(true);
    let via_delay = checked!(number_arg(args, "via_delay_ps_per_mm"));
    let via_delay = checked!(to_stored(via_delay, "via_delay_ps_per_mm"));

    let mut layer_entries: Vec<Value> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for (index, layer) in layers.iter().enumerate() {
        let field = |key: &str| format!("layers[{index}].{key}");
        if layers[..index].iter().any(|held| held.layer == layer.layer) {
            return Ok(invalid_arg(
                &field("layer"),
                format!("'{}' has an entry already", layer.layer),
            ));
        }
        let width = checked!(to_stored(layer.width_mm, &field("width_mm")));
        let gap = checked!(to_stored(layer.gap_mm, &field("gap_mm")));
        if !differential && gap > 0 {
            return Ok(invalid_arg(
                &field("gap_mm"),
                "a single-ended profile has no gap",
            ));
        }
        if differential && (width > 0) != (gap > 0) {
            notes.push(format!(
                "{}: KiCad applies neither width nor gap of a differential profile unless both \
                 are above zero",
                layer.layer
            ));
        }
        layer_entries.push(json!({
            "signal_layer": layer.layer,
            "top_reference_layer": layer.top_reference.as_deref().unwrap_or(NO_LAYER),
            "bottom_reference_layer": layer.bottom_reference.as_deref().unwrap_or(NO_LAYER),
            "width": width,
            "diff_pair_gap": gap,
            "delay": checked!(to_stored(layer.delay_ps_per_mm, &field("delay_ps_per_mm"))),
        }));
    }
    let mut via_overrides: Vec<Value> = Vec::new();
    for (index, entry) in overrides.iter().enumerate() {
        let field = format!("via_overrides[{index}]");
        let mut ends = [
            &entry.signal_from,
            &entry.signal_to,
            &entry.via_from,
            &entry.via_to,
        ];
        for pair in ends.chunks_mut(2) {
            pair.sort_by_key(|layer| depth(layer));
        }
        let mut stored = json!({
            "delay": checked!(to_stored(entry.delay_ps, &format!("{field}.delay_ps")))
        });
        for (key, layer) in ENDS.iter().zip(ends) {
            stored[*key] = json!(layer);
        }
        if via_overrides
            .iter()
            .any(|held| ENDS.iter().all(|key| held[*key] == stored[*key]))
        {
            return Ok(invalid_arg(&field, "these layers have an override already"));
        }
        via_overrides.push(stored);
    }

    if let Some(refusal) =
        refuse_while_kicad_holds_the_project(ctx, &board_path, "tuning profile change").await?
    {
        return Ok(refusal);
    }
    let action = "set_tuning_profile wrote nothing to";
    let (pro, read, mut settings) = checked!(read_project(&board_path, action)?);
    if let Some(refusal) = refuse_unwritable(&settings, name, "set_tuning_profile") {
        return Ok(refusal);
    }
    let copper = checked!(copper_layers(&board_path, action)?);
    let named_layers = layers.iter().enumerate().flat_map(|(index, layer)| {
        [
            ("layer", Some(&layer.layer)),
            ("top_reference", layer.top_reference.as_ref()),
            ("bottom_reference", layer.bottom_reference.as_ref()),
        ]
        .map(|(key, layer)| (format!("layers[{index}].{key}"), layer))
    });
    let override_layers = overrides.iter().enumerate().flat_map(|(index, entry)| {
        [
            ("signal_from", &entry.signal_from),
            ("signal_to", &entry.signal_to),
            ("via_from", &entry.via_from),
            ("via_to", &entry.via_to),
        ]
        .map(|(key, layer)| (format!("via_overrides[{index}].{key}"), Some(layer)))
    });
    for (field, layer) in named_layers.chain(override_layers) {
        if let Some(layer) = layer.filter(|layer| !copper.contains(layer)) {
            return Ok(invalid_arg(
                &field,
                format!(
                    "the board has no copper layer '{layer}'; it has {}",
                    copper.join(", ")
                ),
            ));
        }
    }

    let old = profiles(&settings)
        .find(|profile| profile["profile_name"] == json!(name))
        .cloned();
    if let Some(old) = &old {
        for (list, key, same) in [
            (&mut layer_entries, "layer_entries", &["signal_layer"][..]),
            (&mut via_overrides, "via_overrides", &ENDS[..]),
        ] {
            for entry in list {
                let held = entries(old, key)
                    .iter()
                    .find(|held| same.iter().all(|key| held[*key] == entry[*key]));
                *entry = overlaid(held, entry.take());
            }
        }
    }
    let profile = overlaid(
        old.as_ref(),
        json!({
            "profile_name": name,
            "type": i32::from(differential),
            "target_impedance": impedance,
            "enable_time_domain_tuning": time_domain,
            "layer_entries": layer_entries,
            "via_prop_delay": via_delay,
            "via_overrides": via_overrides,
        }),
    );

    let list = settings
        .as_object_mut()
        .map(|settings| {
            settings
                .entry(SECTION)
                .or_insert_with(|| json!({ "meta": { "version": SCHEMA_VERSION } }))
        })
        .and_then(Value::as_object_mut)
        .map(|section| section.entry(LIST).or_insert_with(|| json!([])))
        .and_then(Value::as_array_mut);
    let Some(list) = list else {
        return Ok(malformed_file_refusal(
            &pro,
            action,
            format!("{SECTION}.{LIST} is not an array in an object"),
        ));
    };
    match list
        .iter_mut()
        .find(|held| held["profile_name"] == json!(name))
    {
        Some(held) => *held = profile.clone(),
        None => list.push(profile.clone()),
    }
    if old.as_ref() != Some(&profile)
        && let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
            &pro,
            "set_tuning_profile",
            &read,
            &settings,
        )?
    {
        return Ok(refusal);
    }
    Ok(CallToolResult::json(&json!({
        "profile": view(&profile, &settings, &copper),
        "created": old.is_none(),
        "notes": notes,
        "file": pro.display().to_string(),
        "source": "file",
        "saved": true,
    })))
}

pub(super) async fn handle_delete_tuning_profile(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let name = match require_str(args, "name") {
        Ok(name) => name,
        Err(refusal) => return Ok(refusal),
    };
    if let Some(refusal) =
        refuse_while_kicad_holds_the_project(ctx, &board_path, "tuning profile change").await?
    {
        return Ok(refusal);
    }
    let action = "delete_tuning_profile wrote nothing to";
    let (pro, read, mut settings) = match read_project(&board_path, action)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    if let Some(refusal) = refuse_unwritable(&settings, name, "delete_tuning_profile")
        .or_else(|| refuse_unknown_profile(&settings, name, &pro))
    {
        return Ok(refusal);
    }
    let classes: Vec<String> = named_by_classes(&settings)
        .filter(|(_, profile)| *profile == name)
        .map(|(class, _)| class.to_string())
        .collect();
    if !classes.is_empty() {
        let message = format!(
            "Tuning profile '{name}' is named by the netclasses {}. Clear it from them first: \
             create_netclass with tuning_profile \"\".",
            classes.join(", ")
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "delete_tuning_profile".to_string(),
                reasons: classes
                    .iter()
                    .map(|class| format!("netclass '{class}' names the profile"))
                    .collect(),
            },
            message,
        ));
    }
    if let Some(list) = settings[SECTION][LIST].as_array_mut() {
        list.retain(|profile| profile["profile_name"] != json!(name));
    }
    if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
        &pro,
        "delete_tuning_profile",
        &read,
        &settings,
    )? {
        return Ok(refusal);
    }
    Ok(CallToolResult::json(&json!({
        "deleted": name,
        "file": pro.display().to_string(),
        "source": "file",
        "saved": true,
    })))
}

#[cfg(test)]
#[path = "tests/tuning_profile_tests.rs"]
mod tuning_profile_tests;
