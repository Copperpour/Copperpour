//! `config` toolset — User preferences, project rules, and effective configuration.
//!
//! Persists user-level config to `~/.copperpour/config.json` and project-level
//! config to `<project_dir>/.copperpour/project.json`. Claude should call
//! `load_user_config` at the start of every session.
//!
//! A configuration file has four states and they are never merged (#580):
//! absent (the defaults, reported as such), loaded, malformed, and unreadable.
//! Only an absent file may read as the defaults. A file that exists and cannot
//! be used is a refusal, because the next save would otherwise persist those
//! defaults over the user's own settings.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{invalid_arg, require_str, ToolContext, ToolDef};
use copperpour_sexp::writer::{write_atomic_if_unchanged, write_new_atomic};
use copperpour_sexp::SexpError;
use serde_json::json;
use std::path::{Path, PathBuf};
use tracing::info;

// ─── Default config ──────────────────────────────────────────────────────────

fn default_user_config() -> serde_json::Value {
    json!({
        "preferred_manufacturers": [],
        "preferred_distributors": ["JLCPCB", "LCSC"],
        "default_passives": {
            "decoupling_cap": "100nF X7R 0402",
            "pull_up": "10k 0402",
            "bulk_cap": "10uF X5R 0805"
        },
        "fab_constraints": {
            "min_trace_width_mm": 0.15,
            "min_via_drill_mm": 0.3,
            "min_clearance_mm": 0.15,
            "layer_count": 2,
            "fab_house": "JLCPCB"
        },
        "naming_conventions": {
            "net_prefix_power": "VCC_",
            "net_prefix_ground": "GND"
        },
        "design_rules": [],
        // Sourcing policy consumed by the upcoming derating/AVL checks.
        // Derating limits are max operating/rated utilization — conservative
        // general practice, not MIL-HDBK-217. An empty AVL means "not
        // enforced", which those checks report as a warning, never a pass.
        "sourcing": {
            "avl": [],
            "derating": {
                "capacitor": { "voltage": 0.80 },
                "resistor": { "power": 0.60 },
                "inductor": { "current": 0.80 },
                "mosfet": { "vds": 0.80, "id": 0.80 },
                "diode": { "vr": 0.80, "if": 0.80 },
                "led": { "if": 0.80 },
                "connector": { "current": 0.80 },
                "regulator": { "power": 0.70, "current": 0.80 }
            }
        }
    })
}

fn default_project_config() -> serde_json::Value {
    json!({
        "design_rules": [],
        "fab_constraints": {},
        "naming_conventions": {},
        // Project-side sourcing overrides. NOTE: deep_merge REPLACES arrays,
        // so a project-level "avl" supersedes the user list entirely rather
        // than appending to it — the same semantics design_rules has.
        "sourcing": {}
    })
}

// ─── Config file paths ───────────────────────────────────────────────────────

/// The user config file, or a refusal when the user's home directory is
/// unknown: defaults are never substituted for the user's settings.
fn user_config_path(operation: &str) -> Result<PathBuf, CallToolResult> {
    super::require_user_path(
        crate::app_dirs::user_state_dir().map(|dir| dir.join("config.json")),
        "the user config",
        operation,
    )
}

fn project_config_path(project_dir: &Path) -> PathBuf {
    crate::app_dirs::project_state_dir(project_dir).join("project.json")
}

// ─── Config I/O helpers ──────────────────────────────────────────────────────

/// What a configuration file on disk turned out to be.
#[derive(Debug)]
enum ConfigRead {
    /// No file. The one state that may read as the defaults.
    Absent,
    /// A JSON object, with the exact text a conditional save must still find.
    Loaded {
        value: serde_json::Value,
        text: String,
    },
    /// The file exists and is not a JSON object.
    Malformed { reason: String },
    /// The file exists, or may, and could not be read: permissions, a
    /// directory at the path, invalid UTF-8.
    Unreadable { reason: String },
}

fn read_config(path: &Path) -> ConfigRead {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                return ConfigRead::Unreadable {
                    reason: format!("broken symbolic link ({error})"),
                };
            }
            return ConfigRead::Absent;
        }
        Err(error) => {
            return ConfigRead::Unreadable {
                reason: error.to_string(),
            }
        }
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value) if value.is_object() => ConfigRead::Loaded { value, text },
        Ok(other) => ConfigRead::Malformed {
            reason: format!(
                "the document root is {}, not an object",
                json_type_name(&other)
            ),
        },
        Err(error) => ConfigRead::Malformed {
            reason: error.to_string(),
        },
    }
}

/// Where a reported configuration came from.
const FROM_FILE: &str = "file";
const FROM_DEFAULTS: &str = "defaults";
/// No project directory was given or configured, so there is no project file
/// to read and the project half is the defaults.
const FROM_NO_PROJECT: &str = "not_configured";

/// A configuration to work from: the document, its origin, and the exact text
/// on disk when there is one.
struct UsableConfig {
    value: serde_json::Value,
    source: &'static str,
    text: Option<String>,
}

fn usable_config(
    path: &Path,
    which: &str,
    default: serde_json::Value,
) -> Result<UsableConfig, CallToolResult> {
    match read_config(path) {
        ConfigRead::Absent => Ok(UsableConfig {
            value: default,
            source: FROM_DEFAULTS,
            text: None,
        }),
        ConfigRead::Loaded { value, text } => Ok(UsableConfig {
            value,
            source: FROM_FILE,
            text: Some(text),
        }),
        ConfigRead::Malformed { reason } => Err(unusable_config(
            path,
            which,
            format!("malformed_json: {reason}"),
        )),
        ConfigRead::Unreadable { reason } => Err(unusable_config(
            path,
            which,
            format!("unreadable: {reason}"),
        )),
    }
}

/// The refusal for a configuration file that exists and cannot be used.
fn unusable_config(path: &Path, which: &str, reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidConfiguration {
            path: path.display().to_string(),
            reason: reason.clone(),
        },
        format!(
            "The {which} configuration at '{}' exists but cannot be used ({reason}). Copperpour did \
             not substitute defaults and wrote nothing, because saving over it would replace \
             your settings. Repair or move the file, then retry.",
            path.display()
        ),
    )
}

/// Create the file when none was read, replace it only if it still holds the
/// text that was read.
fn persist_config(path: &Path, expected: Option<&str>, content: &str) -> Result<(), SexpError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match expected {
        Some(expected) => write_atomic_if_unchanged(path, expected, content),
        None => write_new_atomic(path, content),
    }
}

/// What [`update_config`] committed, read back from disk.
struct SavedConfig {
    value: serde_json::Value,
    created: bool,
}

/// Apply `change` to one configuration file and persist it.
///
/// Persistence is injectable so a test can fail it after a real replacement
/// without racing an editor; production passes [`persist_config`].
fn update_config(
    path: &Path,
    which: &str,
    default: serde_json::Value,
    operation: &str,
    change: impl FnOnce(&mut serde_json::Value) -> Result<(), CallToolResult>,
    persist: impl FnOnce(&Path, Option<&str>, &str) -> Result<(), SexpError>,
) -> Result<SavedConfig, CallToolResult> {
    let UsableConfig {
        mut value, text, ..
    } = usable_config(path, which, default)?;
    change(&mut value)?;
    let content = serde_json::to_string_pretty(&value).map_err(|error| {
        let path = copperpour_sexp::paths::display_path(path);
        let reason =
            format!("Could not serialize the updated {which} configuration at '{path}': {error}");
        CallToolResult::error_kind(
            ToolErrorKind::HandlerError {
                reason: reason.clone(),
            },
            format!("{operation}: {reason}. Nothing was written."),
        )
    })?;
    let created = text.is_none();

    match persist(path, text.as_deref(), &content) {
        Ok(()) => {}
        Err(SexpError::NonRegularWriteTarget { .. }) => {
            let path = copperpour_sexp::paths::display_path(path);
            return Err(CallToolResult::error_kind(
                ToolErrorKind::InvalidConfiguration {
                    path: path.clone(),
                    reason: "non_regular_file: the configuration target is not a regular file"
                        .to_owned(),
                },
                format!(
                    "The {which} configuration path '{path}' is not a regular file. Copperpour \
                     wrote nothing. Use a regular file at that path, not a symbolic link."
                ),
            ));
        }
        // An atomic no-clobber create that finds a file never replaced
        // anything: that is positive evidence nothing was written.
        Err(SexpError::Io(error))
            if created && error.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            return Err(CallToolResult::error_kind(
                ToolErrorKind::Conflict {
                    paths: vec![path.display().to_string()],
                },
                format!(
                    "A {which} configuration appeared at '{}' while it was being created; \
                     nothing was written. Retry to update the file that is there now.",
                    path.display()
                ),
            ));
        }
        // Everything else is reported as uncertain: a readback mismatch
        // follows a replacement (#579), and an I/O error can come before or
        // after one.
        Err(error) => {
            return Err(super::file_outcome_uncertain(
                path,
                operation,
                error.to_string(),
            ))
        }
    }

    match read_config(path) {
        ConfigRead::Loaded {
            value: observed, ..
        } if observed == value => Ok(SavedConfig {
            value: observed,
            created,
        }),
        other => Err(super::file_outcome_uncertain(
            path,
            operation,
            format!("the saved file did not read back as written ({other:?})"),
        )),
    }
}

/// The `change` that sets one dot-path key; a path through a non-object is
/// the caller's argument, not an internal failure.
fn set_key(
    key_path: &str,
    value: serde_json::Value,
) -> impl FnOnce(&mut serde_json::Value) -> Result<(), CallToolResult> + '_ {
    move |config| {
        set_dot_path(config, key_path, value)
            .map_err(|error| invalid_arg("key_path", error.to_string()))
    }
}

/// The `change` that appends one design rule.
fn push_rule(rule: &str) -> impl FnOnce(&mut serde_json::Value) -> Result<(), CallToolResult> + '_ {
    move |config| {
        match config["design_rules"].as_array_mut() {
            Some(rules) => rules.push(json!(rule)),
            None => config["design_rules"] = json!([rule]),
        }
        Ok(())
    }
}

fn design_rules(config: &serde_json::Value) -> Vec<String> {
    config["design_rules"]
        .as_array()
        .map(|rules| {
            rules
                .iter()
                .filter_map(|rule| rule.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Deep merge: overlay values onto base. overlay takes precedence.
fn deep_merge(base: &serde_json::Value, overlay: &serde_json::Value) -> serde_json::Value {
    match (base, overlay) {
        (serde_json::Value::Object(b), serde_json::Value::Object(o)) => {
            let mut merged = b.clone();
            for (key, val) in o {
                let base_val = merged.get(key).cloned().unwrap_or(serde_json::Value::Null);
                merged.insert(key.clone(), deep_merge(&base_val, val));
            }
            serde_json::Value::Object(merged)
        }
        (_, overlay) if !overlay.is_null() => overlay.clone(),
        (base, _) => base.clone(),
    }
}

/// Set a value at a dot-notation path, e.g. "fab_constraints.fab_house" = "JLCPCB".
///
/// Fails with an error (instead of panicking) if a segment of the path already
/// holds a non-object value, since there is nowhere to insert the child key.
fn set_dot_path(
    config: &mut serde_json::Value,
    key_path: &str,
    value: serde_json::Value,
) -> anyhow::Result<()> {
    let parts: Vec<&str> = key_path.split('.').collect();
    let mut current = config;
    for (i, part) in parts.iter().enumerate() {
        if i == parts.len() - 1 {
            // Last part — set the value
            return match current {
                serde_json::Value::Object(map) => {
                    map.insert(part.to_string(), value);
                    Ok(())
                }
                other => anyhow::bail!(
                    "Cannot set '{key_path}': '{}' is not an object (found {})",
                    parts[..i].join("."),
                    json_type_name(other)
                ),
            };
        }
        // Navigate into nested object, creating it if missing.
        if !current.get(*part).map(|v| v.is_object()).unwrap_or(false) {
            match current {
                serde_json::Value::Object(map) => {
                    map.insert(part.to_string(), json!({}));
                }
                other => anyhow::bail!(
                    "Cannot set '{key_path}': '{}' is not an object (found {})",
                    parts[..i].join("."),
                    json_type_name(other)
                ),
            }
        }
        current = current
            .get_mut(*part)
            .expect("just verified or inserted as an object above");
    }
    Ok(())
}

fn json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![
        tool!(
            "load_user_config",
            "Load the user's global Copperpour preferences. Call this at the start of every session \
             to get preferred manufacturers, fab constraints, default passives, and design rules. \
             'source' says whether the answer is the user's file or Copperpour's defaults (no file \
             existed; the defaults are then written for the user to edit and 'persisted' says \
             whether that worked). A file that exists but cannot be parsed or read is refused \
             with invalid_configuration and is never replaced by defaults.",
            json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            |args, ctx| async move { handle_load_user_config(args, ctx).await }
        ),
        tool!(
            "save_user_config",
            "Update a user preference. Use dot-notation for nested keys, e.g. 'fab_constraints.fab_house'. \
             Call this when the user says things like 'always use JLCPCB' or 'I prefer 0402 passives'. \
             Every other key is kept, and the response is the file as read back. Refuses with \
             invalid_configuration, writing nothing, when the existing file cannot be parsed or \
             read, or is not a regular file. If a write cannot be verified, read the file before retrying.",
            json!({
                "type": "object",
                "properties": {
                    "key_path": {
                        "type": "string",
                        "description": "Dot-notation path to the config key, e.g. 'fab_constraints.fab_house' or 'default_passives.decoupling_cap'"
                    },
                    "value": {
                        "description": "New value to set (string, number, array, or object)"
                    }
                },
                "required": ["key_path", "value"]
            }),
            |args, ctx| async move { handle_save_user_config(args, ctx).await }
        ),
        tool!(
            "load_project_config",
            "Load project-specific configuration from <project_dir>/.copperpour/project.json \
             (merged over user config by get_effective_config). 'source' is 'file' or \
             'defaults' (no file; nothing is written). A file that cannot be parsed or read is \
             refused with invalid_configuration. Refuses with invalid_argument when project_dir \
             is blank, or when it is omitted and no default project_dir is configured.",
            json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Path to the KiCAD project directory. If omitted, uses the configured project_dir."
                    }
                },
                "required": []
            }),
            |args, ctx| async move { handle_load_project_config(args, ctx).await }
        ),
        tool!(
            "save_project_config",
            "Save a project-specific rule or override. Same dot-notation as save_user_config \
             but writes to the project's .copperpour/project.json. An unusable existing \
             file is never overwritten. Refuses with invalid_argument when project_dir is \
             blank, or when it is omitted and no default project_dir is configured.",
            json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string", "description": "Project directory (optional, uses configured default)" },
                    "key_path": { "type": "string", "description": "Dot-notation config key" },
                    "value": { "description": "New value to set" }
                },
                "required": ["key_path", "value"]
            }),
            |args, ctx| async move { handle_save_project_config(args, ctx).await }
        ),
        tool!(
            "get_effective_config",
            "Return the merged configuration (user config or defaults + project overrides). \
             This is the config Claude should use for all design decisions. 'sources' says \
             where each half came from ('file', 'defaults', or 'not_configured' when there is no \
             project directory). Refuses with invalid_configuration, naming which file, rather \
             than merging defaults in place of a file that cannot be used. Refuses with \
             invalid_argument if project_dir is blank.",
            json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string", "description": "Project directory (optional)" }
                },
                "required": []
            }),
            |args, ctx| async move { handle_get_effective_config(args, ctx).await }
        ),
        tool!(
            "add_design_rule",
            "Add a natural-language design rule that Claude should follow in this project. \
             Examples: 'Always use 100nF X7R for MCU decoupling within 3mm of power pin', \
             'Route USB D+/D- as 90-ohm differential pair'. For project scope (any scope other \
             than 'user'), refuses with invalid_argument when project_dir is blank, or when it \
             is omitted and no default project_dir is configured.",
            json!({
                "type": "object",
                "properties": {
                    "rule": { "type": "string", "description": "The design rule in plain English" },
                    "scope": {
                        "type": "string",
                        "description": "'user' (applies to all projects) or 'project' (this project only)",
                        "default": "project"
                    },
                    "project_dir": { "type": "string", "description": "Project directory (for project-scoped rules)" }
                },
                "required": ["rule"]
            }),
            |args, ctx| async move { handle_add_design_rule(args, ctx).await }
        ),
        tool!(
            "list_design_rules",
            "List all active design rules (user-level + project-level). Refuses with \
             invalid_argument if project_dir is blank.",
            json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string", "description": "Project directory (optional)" }
                },
                "required": []
            }),
            |args, ctx| async move { handle_list_design_rules(args, ctx).await }
        ),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────
//
// Each handler resolves its paths and hands them to a synchronous core, so the
// cores can be driven against a temporary directory without touching the
// developer's own preferences.

fn load_user_config_at(path: &Path) -> CallToolResult {
    let config = match usable_config(path, "user", default_user_config()) {
        Ok(config) => config,
        Err(refusal) => return refusal,
    };
    let mut body = json!({
        "config": config.value,
        "path": path.to_str().unwrap_or(""),
        "source": config.source,
    });
    if config.source == FROM_DEFAULTS {
        // First run: leave the user a file to edit. A failure here is
        // reported, not swallowed; the defaults are still the answer.
        let content = serde_json::to_string_pretty(&body["config"]).unwrap_or_default();
        match persist_config(path, None, &content) {
            Ok(()) => body["persisted"] = json!(true),
            Err(error) => {
                body["persisted"] = json!(false);
                body["persist_error"] = json!(error.to_string());
            }
        }
        body["note"] = json!(
            "No user preferences file existed, so these are Copperpour's defaults. Project config \
             may override these values."
        );
    } else {
        body["note"] = json!(
            "User preferences loaded from the file. Project config may override these values."
        );
    }
    CallToolResult::json(&body)
}

async fn handle_load_user_config(
    _args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let path = match user_config_path("load_user_config") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    info!(target: "copperpour_core::tools::config", path = %path.display(), "[BETA] Loading user config");
    Ok(load_user_config_at(&path))
}

fn required_value(args: &serde_json::Value) -> Result<serde_json::Value, CallToolResult> {
    match args.get("value") {
        Some(value) if !value.is_null() => Ok(value.clone()),
        _ => Err(invalid_arg("value", "missing")),
    }
}

async fn handle_save_user_config(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let key_path = match require_str(args, "key_path") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let value = match required_value(args) {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };

    let path = match user_config_path("save_user_config") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    info!(target: "copperpour_core::tools::config", key_path = %key_path, "[BETA] Saving user config");
    Ok(
        match update_config(
            &path,
            "user",
            default_user_config(),
            "save_user_config",
            set_key(&key_path, value.clone()),
            persist_config,
        ) {
            Ok(saved) => CallToolResult::json(&json!({
                "updated": key_path,
                "value": value,
                "config": saved.value,
                "path": path.to_str().unwrap_or(""),
                "created": saved.created,
            })),
            Err(refusal) => refusal,
        },
    )
}

async fn handle_load_project_config(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let project_dir = match require_project_dir(args, ctx) {
        Ok(dir) => dir,
        Err(refusal) => return Ok(refusal),
    };
    let path = project_config_path(&project_dir);
    info!(target: "copperpour_core::tools::config", path = %path.display(), "[BETA] Loading project config");
    Ok(
        match usable_config(&path, "project", default_project_config()) {
            Ok(config) => CallToolResult::json(&json!({
                "config": config.value,
                "project_dir": project_dir.to_str().unwrap_or(""),
                "path": path.to_str().unwrap_or(""),
                "source": config.source,
            })),
            Err(refusal) => refusal,
        },
    )
}

async fn handle_save_project_config(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let project_dir = match require_project_dir(args, ctx) {
        Ok(dir) => dir,
        Err(refusal) => return Ok(refusal),
    };
    let key_path = match require_str(args, "key_path") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let value = match required_value(args) {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };

    let path = project_config_path(&project_dir);
    Ok(
        match update_config(
            &path,
            "project",
            default_project_config(),
            "save_project_config",
            set_key(&key_path, value.clone()),
            persist_config,
        ) {
            Ok(saved) => CallToolResult::json(&json!({
                "updated": key_path,
                "value": value,
                "project_dir": project_dir.to_str().unwrap_or(""),
                "path": path.to_str().unwrap_or(""),
                "created": saved.created,
            })),
            Err(refusal) => refusal,
        },
    )
}

/// The user and project documents both tools below read, or the refusal for
/// whichever of them cannot be used.
fn both_configs(
    user_path: &Path,
    project_path: Option<&Path>,
) -> Result<(UsableConfig, UsableConfig), CallToolResult> {
    let user = usable_config(user_path, "user", default_user_config())?;
    let project = match project_path {
        Some(path) => usable_config(path, "project", default_project_config())?,
        None => UsableConfig {
            value: default_project_config(),
            source: FROM_NO_PROJECT,
            text: None,
        },
    };
    Ok((user, project))
}

fn effective_config_at(user_path: &Path, project_path: Option<&Path>) -> CallToolResult {
    let (user, project) = match both_configs(user_path, project_path) {
        Ok(configs) => configs,
        Err(refusal) => return refusal,
    };
    CallToolResult::json(&json!({
        "effective_config": deep_merge(&user.value, &project.value),
        "sources": { "user": user.source, "project": project.source },
        "note": "Merged user defaults + project overrides. Use these values for all design decisions."
    }))
}

async fn handle_get_effective_config(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let project_path = match optional_project_dir(args, ctx) {
        Ok(dir) => dir.map(|dir| project_config_path(&dir)),
        Err(refusal) => return Ok(refusal),
    };
    let user_path = match user_config_path("get_effective_config") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    Ok(effective_config_at(&user_path, project_path.as_deref()))
}

async fn handle_add_design_rule(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let rule = match require_str(args, "rule") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let scope = args["scope"].as_str().unwrap_or("project");

    let (path, which, default) = if scope == "user" {
        match user_config_path("add_design_rule") {
            Ok(path) => (path, "user", default_user_config()),
            Err(refusal) => return Ok(refusal),
        }
    } else {
        let project_dir = match require_project_dir(args, ctx) {
            Ok(dir) => dir,
            Err(refusal) => return Ok(refusal),
        };
        (
            project_config_path(&project_dir),
            "project",
            default_project_config(),
        )
    };
    Ok(
        match update_config(
            &path,
            which,
            default,
            "add_design_rule",
            push_rule(&rule),
            persist_config,
        ) {
            Ok(saved) => CallToolResult::json(&json!({
                "added_rule": rule,
                "scope": scope,
                "path": path.to_str().unwrap_or(""),
                "created": saved.created,
            })),
            Err(refusal) => refusal,
        },
    )
}

fn list_design_rules_at(user_path: &Path, project_path: Option<&Path>) -> CallToolResult {
    let (user, project) = match both_configs(user_path, project_path) {
        Ok(configs) => configs,
        Err(refusal) => return refusal,
    };
    let user_rules = design_rules(&user.value);
    let project_rules = design_rules(&project.value);
    CallToolResult::json(&json!({
        "user_rules": user_rules,
        "project_rules": project_rules,
        "total": user_rules.len() + project_rules.len(),
        "sources": { "user": user.source, "project": project.source },
    }))
}

async fn handle_list_design_rules(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let project_path = match optional_project_dir(args, ctx) {
        Ok(dir) => dir.map(|dir| project_config_path(&dir)),
        Err(refusal) => return Ok(refusal),
    };
    let user_path = match user_config_path("list_design_rules") {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    Ok(list_design_rules_at(&user_path, project_path.as_deref()))
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

fn optional_project_dir(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> Result<Option<PathBuf>, CallToolResult> {
    match args.get("project_dir") {
        None => Ok(ctx.config.project_dir.clone()),
        Some(serde_json::Value::String(dir)) if !dir.trim().is_empty() => {
            Ok(Some(PathBuf::from(dir)))
        }
        Some(_) => Err(invalid_arg(
            "project_dir",
            "must be a non-empty path string",
        )),
    }
}

fn require_project_dir(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> Result<PathBuf, CallToolResult> {
    optional_project_dir(args, ctx)?.ok_or_else(|| {
        invalid_arg(
            "project_dir",
            "no project directory specified; pass 'project_dir' or configure a default",
        )
    })
}

#[cfg(test)]
mod dot_path_and_merge_tests {
    use super::*;

    #[test]
    fn deep_merge_overlays_nested_object_keys() {
        let base = json!({
            "fab_constraints": { "fab_house": "JLCPCB", "layer_count": 2 },
            "design_rules": []
        });
        let overlay = json!({
            "fab_constraints": { "layer_count": 4 }
        });

        let merged = deep_merge(&base, &overlay);

        assert_eq!(merged["fab_constraints"]["fab_house"], "JLCPCB");
        assert_eq!(merged["fab_constraints"]["layer_count"], 4);
        assert_eq!(merged["design_rules"], json!([]));
    }

    /// The sourcing policy the derating/AVL checks read must exist in the
    /// defaults with the documented limits — a missing key would make those
    /// checks silently unenforceable, the #218 class.
    #[test]
    fn default_sourcing_policy_is_present_with_conservative_limits() {
        let user = default_user_config();
        assert_eq!(user["sourcing"]["avl"], json!([]));
        assert_eq!(user["sourcing"]["derating"]["capacitor"]["voltage"], 0.80);
        assert_eq!(user["sourcing"]["derating"]["resistor"]["power"], 0.60);
        assert_eq!(user["sourcing"]["derating"]["regulator"]["power"], 0.70);
        assert_eq!(default_project_config()["sourcing"], json!({}));
    }

    /// A project-level AVL REPLACES the user list (deep_merge array
    /// semantics) — pinned so a future "append" change is a decision, not
    /// an accident.
    #[test]
    fn project_avl_replaces_user_avl_wholesale() {
        let user = json!({ "sourcing": { "avl": ["Murata", "TDK"] } });
        let project = json!({ "sourcing": { "avl": ["Vishay"] } });
        let merged = deep_merge(&user, &project);
        assert_eq!(merged["sourcing"]["avl"], json!(["Vishay"]));
    }

    #[test]
    fn deep_merge_null_overlay_value_keeps_base() {
        let base = json!({ "fab_house": "JLCPCB" });
        let overlay = json!({ "fab_house": null });

        let merged = deep_merge(&base, &overlay);

        assert_eq!(merged["fab_house"], "JLCPCB");
    }

    #[test]
    fn set_dot_path_sets_top_level_key() {
        let mut config = json!({});
        set_dot_path(&mut config, "fab_house", json!("JLCPCB")).expect("should succeed");
        assert_eq!(config["fab_house"], "JLCPCB");
    }

    #[test]
    fn set_dot_path_creates_missing_intermediate_objects() {
        let mut config = json!({});
        set_dot_path(&mut config, "fab_constraints.fab_house", json!("JLCPCB"))
            .expect("should succeed");
        assert_eq!(config["fab_constraints"]["fab_house"], "JLCPCB");
    }

    #[test]
    fn set_dot_path_overwrites_existing_nested_value() {
        let mut config = json!({ "fab_constraints": { "fab_house": "PCBWay" } });
        set_dot_path(&mut config, "fab_constraints.fab_house", json!("JLCPCB"))
            .expect("should succeed");
        assert_eq!(config["fab_constraints"]["fab_house"], "JLCPCB");
    }

    #[test]
    fn set_dot_path_errors_instead_of_panicking_on_non_object_root() {
        // Regression test: a corrupted config file that parses as valid JSON
        // but isn't a `{...}` object used to make this function panic via
        // `.unwrap()` on a failed `get_mut`, crashing the whole server.
        let mut config = json!(null);
        let result = set_dot_path(&mut config, "fab_constraints.fab_house", json!("JLCPCB"));
        assert!(result.is_err());
    }

    #[test]
    fn set_dot_path_replaces_scalar_intermediate_segment_with_object() {
        // "fab_constraints" already holds a string, not an object. The parent
        // (root) is still an object, so it's free to replace that key with a
        // fresh nested object rather than erroring — this matches the
        // function's pre-existing "create if needed" behavior.
        let mut config = json!({ "fab_constraints": "JLCPCB" });
        set_dot_path(&mut config, "fab_constraints.fab_house", json!("PCBWay"))
            .expect("should succeed by replacing the scalar with an object");
        assert_eq!(config["fab_constraints"]["fab_house"], "PCBWay");
    }
}

#[cfg(test)]
mod config_state_tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;
    use crate::mcp::protocol::ToolContent;

    /// A truncated document that still visibly holds the user's settings.
    const TRUNCATED: &str =
        r#"{"kicad_cli": "D:/tools/kicad-cli.exe", "sourcing": {"avl": ["Vishay", "Murata"]},"#;

    fn body(result: &CallToolResult) -> serde_json::Value {
        match result.content.first() {
            Some(ToolContent::Text { text }) => serde_json::from_str(text).unwrap(),
            other => panic!("expected text content, got {other:?}"),
        }
    }

    fn text(result: &CallToolResult) -> String {
        match result.content.first() {
            Some(ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text content, got {other:?}"),
        }
    }

    fn config_in(dir: &Path) -> PathBuf {
        dir.join("copperpour").join("config.json")
    }

    fn write(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[tokio::test]
    async fn project_config_save_handler_refuses_null_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let project = project_config_path(dir.path());
        let before = r#"{"ui":{"theme":"dark"},"custom":false}"#;
        write(&project, before);
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = handle_save_project_config(
            &json!({"project_dir": dir.path(), "key_path": "ui.theme", "value": null}),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error, "{result:?}");
        let body = body(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "value", "{body}");
        assert_eq!(std::fs::read_to_string(project).unwrap(), before);
    }

    #[test]
    fn the_four_read_states_stay_apart() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        assert!(matches!(read_config(&path), ConfigRead::Absent));

        write(&path, r#"{"a": 1}"#);
        assert!(matches!(read_config(&path), ConfigRead::Loaded { .. }));

        write(&path, TRUNCATED);
        assert!(matches!(read_config(&path), ConfigRead::Malformed { .. }));

        write(&path, "[1, 2]");
        let ConfigRead::Malformed { reason } = read_config(&path) else {
            panic!("a non-object root is not a configuration")
        };
        assert!(reason.contains("array"), "{reason}");

        // A directory where the file should be: present, and not readable.
        let blocked = dir.path().join("blocked").join("config.json");
        std::fs::create_dir_all(&blocked).unwrap();
        assert!(matches!(
            read_config(&blocked),
            ConfigRead::Unreadable { .. }
        ));
    }

    #[test]
    fn an_absent_file_answers_with_the_defaults_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        let result = load_user_config_at(&path);
        assert!(!result.is_error);
        let body = body(&result);
        assert_eq!(body["source"], "defaults", "{body}");
        assert_eq!(body["persisted"], true, "{body}");
        assert_eq!(body["config"], default_user_config());
        assert!(
            matches!(read_config(&path), ConfigRead::Loaded { .. }),
            "the defaults were left on disk for the user to edit"
        );

        let again = body_of_loaded(&path);
        assert_eq!(again["source"], "file", "{again}");
        assert!(again.get("persisted").is_none(), "{again}");
    }

    fn body_of_loaded(path: &Path) -> serde_json::Value {
        body(&load_user_config_at(path))
    }

    #[test]
    fn a_failed_first_persistence_is_reported_not_swallowed() {
        let dir = tempfile::tempdir().unwrap();
        // The parent of the config directory is a file, so it cannot be made.
        let blocker = dir.path().join("copperpour");
        std::fs::write(&blocker, "not a directory").unwrap();
        let path = blocker.join("config.json");

        let result = load_user_config_at(&path);
        // `copperpour/config.json` under a *file* reads as unreadable on some
        // platforms and absent on others; both are truthful, neither is "loaded".
        if result.is_error {
            assert_eq!(
                extract_error_kind(&result).as_deref(),
                Some("invalid_configuration")
            );
            return;
        }
        let body = body(&result);
        assert_eq!(body["source"], "defaults", "{body}");
        assert_eq!(body["persisted"], false, "{body}");
        assert!(body["persist_error"].is_string(), "{body}");
    }

    #[test]
    fn a_malformed_file_is_refused_by_load_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        write(&path, TRUNCATED);

        let result = load_user_config_at(&path);
        assert!(result.is_error);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("invalid_configuration")
        );
        let body = body(&result);
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .starts_with("malformed_json:"),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), TRUNCATED);
    }

    #[test]
    fn a_save_over_a_malformed_file_is_refused_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        write(&path, TRUNCATED);

        let refusal = update_config(
            &path,
            "user",
            default_user_config(),
            "save_user_config",
            set_key("ui.theme", json!("dark")),
            persist_config,
        )
        .err()
        .expect("a save after a failed read must refuse");
        assert_eq!(
            extract_error_kind(&refusal).as_deref(),
            Some("invalid_configuration")
        );
        assert!(text(&refusal).contains("wrote nothing"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            TRUNCATED,
            "the user's settings are still there to repair"
        );
    }

    #[test]
    fn a_save_keeps_every_other_key_and_reports_the_readback() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        write(
            &path,
            r#"{"kicad_cli": "D:/tools/kicad-cli.exe", "ui": {"density": "compact"}}"#,
        );

        let saved = update_config(
            &path,
            "user",
            default_user_config(),
            "save_user_config",
            set_key("ui.theme", json!("dark")),
            persist_config,
        )
        .expect("a usable file is updated");
        assert!(!saved.created);
        assert_eq!(saved.value["kicad_cli"], "D:/tools/kicad-cli.exe");
        assert_eq!(saved.value["ui"]["density"], "compact");
        assert_eq!(saved.value["ui"]["theme"], "dark");
        let ConfigRead::Loaded { value, .. } = read_config(&path) else {
            panic!("the saved file parses")
        };
        assert_eq!(value, saved.value, "the response is the committed file");
    }

    #[test]
    fn a_save_with_no_file_creates_one_from_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        let saved = update_config(
            &path,
            "user",
            default_user_config(),
            "save_user_config",
            set_key("ui.theme", json!("dark")),
            persist_config,
        )
        .expect("an absent file is created");
        assert!(saved.created);
        let mut expected = default_user_config();
        expected["ui"] = json!({ "theme": "dark" });
        assert_eq!(saved.value, expected);
    }

    /// The conditional writer returns `Conflict` both before a replacement and
    /// after one whose readback differs, so neither timing may be reported as
    /// a no-write refusal (#579).
    #[test]
    fn persistence_conflicts_require_inspection_before_retry() {
        for after_replacement in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let path = config_in(dir.path());
            let original = r#"{"ui": {"density": "compact"}}"#;
            write(&path, original);

            let refusal = update_config(
                &path,
                "user",
                default_user_config(),
                "save_user_config",
                set_key("ui.theme", json!("dark")),
                |target, expected, content| {
                    let path = target.to_path_buf();
                    if after_replacement {
                        persist_config(target, expected, content).unwrap();
                        return Err(SexpError::ReadbackMismatch { path });
                    }
                    Err(SexpError::Conflict { path })
                },
            )
            .err()
            .expect("a persistence conflict is not a success");

            assert_eq!(
                extract_error_kind(&refusal).as_deref(),
                Some("mutation_outcome_uncertain")
            );
            let message = text(&refusal);
            assert!(!message.contains("nothing was written"), "{message}");
            assert!(message.contains("read it before retrying"), "{message}");
            let on_disk = std::fs::read_to_string(&path).unwrap();
            assert_eq!(on_disk == original, !after_replacement);
        }
    }

    /// Creating a file that turns out to exist never replaced anything, so
    /// that one case may say nothing was written.
    #[test]
    fn a_file_that_appears_during_creation_is_a_no_write_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        let refusal = update_config(
            &path,
            "user",
            default_user_config(),
            "save_user_config",
            set_key("ui.theme", json!("dark")),
            |_, expected, _| {
                assert!(expected.is_none(), "no file was read, so none is expected");
                Err(SexpError::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "appeared",
                )))
            },
        )
        .err()
        .expect("the race is reported");
        assert_eq!(extract_error_kind(&refusal).as_deref(), Some("conflict"));
        assert!(text(&refusal).contains("nothing was written"));
    }

    #[test]
    fn a_readback_that_differs_is_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_in(dir.path());
        write(&path, r#"{"a": 1}"#);
        let refusal = update_config(
            &path,
            "user",
            default_user_config(),
            "save_user_config",
            set_key("b", json!(2)),
            |target, _, _| {
                std::fs::write(target, r#"{"someone": "else"}"#).unwrap();
                Ok(())
            },
        )
        .err()
        .expect("a file that does not show the change is not a success");
        assert_eq!(
            extract_error_kind(&refusal).as_deref(),
            Some("mutation_outcome_uncertain")
        );
    }

    #[test]
    fn either_unusable_file_refuses_the_merged_view_and_names_which() {
        let dir = tempfile::tempdir().unwrap();
        let user = config_in(dir.path());
        let project = dir
            .path()
            .join("proj")
            .join(".copperpour")
            .join("project.json");

        let clean = body(&effective_config_at(&user, Some(&project)));
        assert_eq!(
            clean["sources"],
            json!({ "user": "defaults", "project": "defaults" })
        );
        let no_project = body(&effective_config_at(&user, None));
        assert_eq!(no_project["sources"]["project"], "not_configured");

        write(&project, TRUNCATED);
        let refusal = effective_config_at(&user, Some(&project));
        assert_eq!(
            extract_error_kind(&refusal).as_deref(),
            Some("invalid_configuration")
        );
        assert!(text(&refusal).contains("project configuration"));
        let rules = list_design_rules_at(&user, Some(&project));
        assert_eq!(
            extract_error_kind(&rules).as_deref(),
            Some("invalid_configuration")
        );

        std::fs::remove_file(&project).unwrap();
        write(&user, TRUNCATED);
        let refusal = effective_config_at(&user, Some(&project));
        assert!(text(&refusal).contains("user configuration"));
    }

    #[test]
    fn a_design_rule_is_appended_and_never_over_a_malformed_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".copperpour").join("project.json");
        let saved = update_config(
            &path,
            "project",
            default_project_config(),
            "add_design_rule",
            push_rule("Route USB as a 90-ohm pair"),
            persist_config,
        )
        .expect("the update succeeds");
        assert_eq!(
            design_rules(&saved.value),
            vec!["Route USB as a 90-ohm pair".to_string()]
        );

        write(&path, TRUNCATED);
        let refusal = update_config(
            &path,
            "project",
            default_project_config(),
            "add_design_rule",
            push_rule("second"),
            persist_config,
        )
        .err()
        .unwrap();
        assert_eq!(
            extract_error_kind(&refusal).as_deref(),
            Some("invalid_configuration")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), TRUNCATED);
    }

    async fn served_call(
        handler: &crate::mcp::handler::McpHandler,
        tool: &str,
        arguments: serde_json::Value,
    ) -> (bool, serde_json::Value) {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .expect("json-rpc response");
        assert!(response.error.is_none(), "rpc error: {response:?}");
        let result = response.result.expect("tool result");
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        (is_error, body)
    }

    async fn served_config_handler(
        project_dir: Option<PathBuf>,
    ) -> crate::mcp::handler::McpHandler {
        crate::test_handler(crate::tools::ServerConfig {
            project_dir,
            ..Default::default()
        })
        .await
        .unwrap()
    }

    /// Re-run `test_path` in a child process with an isolated working directory,
    /// per-user home, and lock state directory, bounded by a deadline.
    fn run_in_isolated_cwd_and_home(test_path: &str, child_env: &str) -> bool {
        if std::env::var_os(child_env).is_some() {
            return false;
        }
        let work = tempfile::tempdir().unwrap();
        let cwd = work.path().join("cwd");
        let home = work.path().join("home");
        let state = work.path().join("state");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let stdout_path = work.path().join("stdout.log");
        let stderr_path = work.path().join("stderr.log");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_path, "--nocapture"])
            .current_dir(&cwd)
            .env(child_env, "1")
            .env(crate::app_dirs::HOME_OVERRIDE, &home)
            .env("HOME", &home)
            .env("APPDATA", &home)
            .env("COPPERPOUR_STATE_DIR", &state)
            .stdout(std::process::Stdio::from(
                std::fs::File::create(&stdout_path).unwrap(),
            ))
            .stderr(std::process::Stdio::from(
                std::fs::File::create(&stderr_path).unwrap(),
            ))
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
                let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
                panic!(
                    "{test_path} child timed out after 30s:\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
        let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
        assert!(
            status.success() && stdout.contains("1 passed"),
            "{test_path} child failed ({status}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        );
        true
    }

    fn assert_cwd_empty(context: &str) {
        let cwd = std::env::current_dir().unwrap();
        let entries: Vec<_> = std::fs::read_dir(&cwd)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(
            entries.is_empty(),
            "{context}: unexpected entries in working directory '{}': {entries:?}",
            cwd.display()
        );
    }

    #[tokio::test]
    async fn project_config_tools_refuse_missing_project_dir_with_invalid_argument() {
        if run_in_isolated_cwd_and_home(
            "tools::config::config_state_tests::project_config_tools_refuse_missing_project_dir_with_invalid_argument",
            "COPPERPOUR_TEST_MISSING_PROJECT_DIR_CHILD",
        ) {
            return;
        }

        let handler = served_config_handler(None).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let expected_reason =
            "no project directory specified; pass 'project_dir' or configure a default";
        let expected_message = format!("Argument 'project_dir' is invalid: {expected_reason}");

        for (tool, args) in [
            (
                "save_project_config",
                json!({ "key_path": "fab_constraints.fab_house", "value": "JLCPCB" }),
            ),
            ("load_project_config", json!({})),
            (
                "add_design_rule",
                json!({ "rule": "Route USB D+/D- as 90-ohm pair" }),
            ),
        ] {
            let (is_error, body) = served_call(&handler, tool, args).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], "project_dir", "{tool}: {body}");
            assert_eq!(body["error"]["reason"], expected_reason, "{tool}: {body}");
            assert_eq!(body["message"], expected_message, "{tool}: {body}");
            assert_cwd_empty(tool);
            assert!(reporter.captured().is_empty(), "{tool}: {body}");
        }

        // Omitting project_dir on optional readers still succeeds with
        // sources.project = "not_configured" when no server default is set.
        let (is_error, effective) = served_call(&handler, "get_effective_config", json!({})).await;
        assert!(!is_error, "{effective}");
        assert_eq!(
            effective["sources"],
            json!({ "user": "defaults", "project": "not_configured" }),
            "{effective}"
        );
        let (is_error, rules) = served_call(&handler, "list_design_rules", json!({})).await;
        assert!(!is_error, "{rules}");
        assert_eq!(
            rules["sources"],
            json!({ "user": "defaults", "project": "not_configured" }),
            "{rules}"
        );
        assert_eq!(rules["project_rules"], json!([]), "{rules}");
        assert_cwd_empty("optional readers without project_dir");

        // Post-replace readback mismatch on save_project_config stays captured,
        // and a subsequent expected refusal is not captured.
        {
            let dir = tempfile::tempdir().unwrap();
            let config = project_config_path(dir.path());
            let external = r#"{"external": true}"#;
            write(&config, r#"{"fab":{"house":"JLCPCB"}}"#);
            copperpour_sexp::writer::test_hooks::save_after_replace(&config, external);
            let (is_error, body) = served_call(
                &handler,
                "save_project_config",
                json!({
                    "project_dir": dir.path(),
                    "key_path": "fab.house",
                    "value": "PCBWay"
                }),
            )
            .await;
            assert!(is_error, "{body}");
            assert!(
                !copperpour_sexp::writer::test_hooks::armed(&config),
                "post-replace hook must have run: {body}"
            );
            assert_eq!(std::fs::read_to_string(&config).unwrap(), external);
            assert_eq!(
                body["error"]["kind"], "mutation_outcome_uncertain",
                "{body}"
            );
            assert_eq!(body["error"]["operation"], "save_project_config", "{body}");
            assert_eq!(
                body["error"]["path"],
                config.display().to_string(),
                "{body}"
            );
            let message = body["message"].as_str().unwrap();
            assert!(message.contains(&config.display().to_string()), "{body}");
            assert!(message.contains("read it before retrying"), "{body}");
            assert!(!message.contains("nothing was written"), "{body}");
            let captured = reporter.captured();
            assert_eq!(captured.len(), 1, "{captured:?}");
            assert_eq!(captured[0].tool, "save_project_config", "{captured:?}");
            assert_eq!(
                captured[0].error_kind, "mutation_outcome_uncertain",
                "{captured:?}"
            );

            let (is_error, body) = served_call(
                &handler,
                "save_project_config",
                json!({ "key_path": "fab.house", "value": "JLCPCB" }),
            )
            .await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "project_dir", "{body}");
            assert_eq!(body["error"]["reason"], expected_reason, "{body}");
            assert_eq!(body["message"], expected_message, "{body}");
            assert_eq!(std::fs::read_to_string(&config).unwrap(), external);
            assert_cwd_empty("subsequent missing project_dir refusal");
            assert_eq!(reporter.captured(), captured);
        }
    }

    #[tokio::test]
    async fn project_config_tools_refuse_blank_project_dir_without_writing() {
        if run_in_isolated_cwd_and_home(
            "tools::config::config_state_tests::project_config_tools_refuse_blank_project_dir_without_writing",
            "COPPERPOUR_TEST_BLANK_PROJECT_DIR_CHILD",
        ) {
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let project = project_config_path(dir.path());
        let before = r#"{"fab":{"house":"OSH Park"}}"#;
        write(&project, before);

        let handler = served_config_handler(Some(dir.path().to_path_buf())).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let expected_reason = "must be a non-empty path string";
        let expected_message = format!("Argument 'project_dir' is invalid: {expected_reason}");

        for blank in ["", "   "] {
            for (tool, args) in [
                (
                    "save_project_config",
                    json!({ "project_dir": blank, "key_path": "fab.house", "value": "JLCPCB" }),
                ),
                ("load_project_config", json!({ "project_dir": blank })),
                (
                    "add_design_rule",
                    json!({ "project_dir": blank, "rule": "Keep traces short" }),
                ),
                ("get_effective_config", json!({ "project_dir": blank })),
                ("list_design_rules", json!({ "project_dir": blank })),
            ] {
                let (is_error, body) = served_call(&handler, tool, args).await;
                assert!(is_error, "{tool} ({blank:?}): {body}");
                assert_eq!(
                    body["error"]["kind"], "invalid_argument",
                    "{tool} ({blank:?}): {body}"
                );
                assert_eq!(
                    body["error"]["field"], "project_dir",
                    "{tool} ({blank:?}): {body}"
                );
                assert_eq!(
                    body["error"]["reason"], expected_reason,
                    "{tool} ({blank:?}): {body}"
                );
                assert_eq!(
                    body["message"], expected_message,
                    "{tool} ({blank:?}): {body}"
                );
                assert_eq!(
                    std::fs::read_to_string(&project).unwrap(),
                    before,
                    "{tool} must not touch the configured project config"
                );
                assert_cwd_empty(&format!("{tool} ({blank:?})"));
                assert!(reporter.captured().is_empty(), "{tool} ({blank:?}): {body}");
            }
        }

        // Omitting project_dir still resolves to the configured default across
        // both project-requiring tools and optional readers.
        let (is_error, saved) = served_call(
            &handler,
            "save_project_config",
            json!({ "key_path": "fab.house", "value": "JLCPCB" }),
        )
        .await;
        assert!(!is_error, "{saved}");
        let (is_error, loaded) = served_call(&handler, "load_project_config", json!({})).await;
        assert!(!is_error, "{loaded}");
        assert_eq!(loaded["config"]["fab"]["house"], "JLCPCB", "{loaded}");
        let (is_error, added) = served_call(
            &handler,
            "add_design_rule",
            json!({ "rule": "Route USB D+/D- as 90-ohm pair" }),
        )
        .await;
        assert!(!is_error, "{added}");
        let (is_error, effective) = served_call(&handler, "get_effective_config", json!({})).await;
        assert!(!is_error, "{effective}");
        assert_eq!(effective["sources"]["project"], "file", "{effective}");
        assert_eq!(
            effective["effective_config"]["fab"]["house"], "JLCPCB",
            "{effective}"
        );
        let (is_error, rules) = served_call(&handler, "list_design_rules", json!({})).await;
        assert!(!is_error, "{rules}");
        assert_eq!(rules["sources"]["project"], "file", "{rules}");
        assert_eq!(
            rules["project_rules"],
            json!(["Route USB D+/D- as 90-ohm pair"]),
            "{rules}"
        );
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert_eq!(on_disk["fab"]["house"], "JLCPCB");
        assert_eq!(
            on_disk["design_rules"],
            json!(["Route USB D+/D- as 90-ohm pair"])
        );
        assert_cwd_empty("omitted project_dir with configured default");
    }

    #[tokio::test]
    async fn project_config_handlers_refuse_malformed_project_dir_directly() {
        let dir = tempfile::tempdir().unwrap();
        let project = project_config_path(dir.path());
        let before = r#"{"fab":{"house":"OSH Park"}}"#;
        write(&project, before);
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                project_dir: Some(dir.path().to_path_buf()),
                ..Default::default()
            },
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );

        for bad in [json!(7), json!(null)] {
            for result in [
                handle_save_project_config(
                    &json!({ "project_dir": bad, "key_path": "fab.house", "value": "JLCPCB" }),
                    &ctx,
                )
                .await
                .unwrap(),
                handle_load_project_config(&json!({ "project_dir": bad }), &ctx)
                    .await
                    .unwrap(),
                handle_add_design_rule(&json!({ "project_dir": bad, "rule": "r" }), &ctx)
                    .await
                    .unwrap(),
                handle_get_effective_config(&json!({ "project_dir": bad }), &ctx)
                    .await
                    .unwrap(),
                handle_list_design_rules(&json!({ "project_dir": bad }), &ctx)
                    .await
                    .unwrap(),
            ] {
                assert!(result.is_error, "{bad}: {result:?}");
                let body = body(&result);
                assert_eq!(body["error"]["kind"], "invalid_argument", "{bad}: {body}");
                assert_eq!(body["error"]["field"], "project_dir", "{bad}: {body}");
                assert_eq!(
                    body["error"]["reason"], "must be a non-empty path string",
                    "{bad}: {body}"
                );
            }
            assert_eq!(std::fs::read_to_string(&project).unwrap(), before);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_dangling_project_config_symlink_is_refused_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let config = project_config_path(dir.path());
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let missing = dir.path().join("missing.json");
        std::os::unix::fs::symlink(&missing, &config).unwrap();

        let handler = served_config_handler(None).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        for (tool, args) in [
            (
                "save_project_config",
                json!({
                    "project_dir": dir.path(),
                    "key_path": "fab.house",
                    "value": "JLCPCB"
                }),
            ),
            ("load_project_config", json!({ "project_dir": dir.path() })),
            (
                "add_design_rule",
                json!({
                    "project_dir": dir.path(),
                    "rule": "Route USB D+/D- as 90-ohm pair"
                }),
            ),
        ] {
            let (is_error, body) = served_call(&handler, tool, args).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(
                body["error"]["kind"], "invalid_configuration",
                "{tool}: {body}"
            );
            assert_eq!(
                body["error"]["path"],
                config.display().to_string(),
                "{tool}: {body}"
            );
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .is_some_and(|r| r.starts_with("unreadable: broken symbolic link (")),
                "{tool}: {body}"
            );
            let message = body["message"].as_str().unwrap();
            assert!(message.contains("wrote nothing"), "{tool}: {body}");
            assert!(
                message.contains("Repair or move the file, then retry."),
                "{tool}: {body}"
            );
            assert_eq!(std::fs::read_link(&config).unwrap(), missing);
            assert!(!missing.exists(), "{tool} must not create symlink target");
            assert!(reporter.captured().is_empty(), "{tool}: {body}");
        }
    }
}
