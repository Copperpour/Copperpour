//! The text settings a saved sheet takes from its owning project.

use super::{
    SchematicOwnership, canonical_or_raw, resolve_schematic_owners, resolve_schematic_ownership,
};
use copperpour_sexp::{
    text_bounds::{LabelRatios, UnitNotation},
    writer::read_consistent,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) type ProjectSettings = serde_json::Map<String, Value>;

/// The project that owns the sheet at `path` and its settings, or `None` when
/// no project is near it. `Err` names the project, if known, and the reason.
pub(super) fn owning_project(
    path: &Path,
) -> Result<Option<(SchematicOwnership, ProjectSettings)>, (Value, &'static str)> {
    let Some(owner) =
        resolve_schematic_ownership(path).map_err(|_| (json!({}), "unresolved_project_owner"))?
    else {
        return Ok(None);
    };
    let settings = settings_of(&owner)?;
    Ok(Some((owner, settings)))
}

fn settings_of(owner: &SchematicOwnership) -> Result<ProjectSettings, (Value, &'static str)> {
    read_consistent(&owner.project_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(|| {
            let source = json!({ "project": owner.project_file });
            (source, "unreadable_project")
        })
}

/// The first project that places the sheet at `path` and the ratios all of
/// them agree on, or `None` when no project is near it.
fn agreed_label_ratios(
    path: &Path,
) -> Result<Option<(SchematicOwnership, LabelRatios)>, (Value, &'static str)> {
    let owners =
        resolve_schematic_owners(path).map_err(|_| (json!({}), "unresolved_project_owner"))?;
    let mut agreed: Option<(SchematicOwnership, LabelRatios)> = None;
    for owner in owners {
        let ratios = label_ratios(&settings_of(&owner)?);
        match &agreed {
            None => agreed = Some((owner, ratios)),
            Some((_, first)) if *first == ratios => {}
            Some((first, _)) => {
                let projects = [&first.project_file, &owner.project_file];
                return Err((json!({ "projects": projects }), "projects_differ"));
            }
        }
    }
    Ok(agreed)
}

/// The ratios KiCad places the saved sheet's labels and pin text at, and the
/// report of where they come from: the project, or the ratios all projects
/// sharing the sheet agree on. A sheet without a project has KiCad's defaults.
/// They are only assumed when its projects cannot be told or read, or differ.
pub(super) fn saved_label_ratios(path: &Path) -> (LabelRatios, Value) {
    let path = canonical_or_raw(path);
    let (ratios, mut report) = match agreed_label_ratios(&path) {
        Ok(Some((owner, ratios))) => (
            ratios,
            json!({ "source": "project", "project": owner.project_file }),
        ),
        Ok(None) => (
            LabelRatios::default(),
            json!({ "source": "kicad_defaults" }),
        ),
        Err((mut report, reason)) => {
            report["source"] = json!("assumed_defaults");
            report["reason"] = json!(reason);
            (LabelRatios::default(), report)
        }
    };
    report["text_offset_ratio"] = json!(ratios.text_offset);
    report["label_size_ratio"] = json!(ratios.label_size);
    (ratios, report)
}

/// Add [`saved_label_ratios`]' report to a tool's answer when the ratios it
/// measured at were only assumed.
pub(super) fn disclose_assumed_ratios(answer: &mut Value, report: &Value) {
    if report["source"] == "assumed_defaults" {
        answer["text_ratios"] = report.clone();
    }
}

/// The ratios KiCad uses after loading the project's settings.
pub(super) fn label_ratios(project: &ProjectSettings) -> LabelRatios {
    let setting = |path: &str| project.get("schematic").and_then(|s| s.pointer(path));
    let ratio = |path| setting(path).and_then(Value::as_f64);
    let text_offset = ratio("/drawing/text_offset_ratio");
    let mut label_size = ratio("/drawing/label_size_ratio");
    // Version 0 had one ratio for both, and `SCHEMATIC_SETTINGS` migrates it
    // so. Without a version, KiCad skips the migration.
    if setting("/meta/version").and_then(Value::as_i64) == Some(0) {
        label_size = text_offset.or(label_size);
    }
    // KiCad resets a ratio outside this range to its default.
    let loaded = |ratio: Option<f64>, default| {
        ratio
            .filter(|ratio| (0.0..=2.0).contains(ratio))
            .unwrap_or(default)
    };
    let default = LabelRatios::default();
    LabelRatios {
        text_offset: loaded(text_offset, default.text_offset),
        label_size: loaded(label_size, default.label_size),
    }
}

/// The multi-unit reference notation KiCad loads from `project`.
pub(super) fn unit_notation(project: &ProjectSettings) -> UnitNotation {
    let setting = |key: &str, fallback: u32| {
        let Some(value) = project.get("schematic").and_then(|s| s.get(key)) else {
            return fallback;
        };
        let integer = value.as_i64().or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite() && (-1e9..=1e9).contains(v))
                .map(|v| v.trunc() as i64)
        });
        integer
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(fallback)
    };
    let default = UnitNotation::default();
    UnitNotation::new(
        setting("subpart_id_separator", default.separator),
        setting("subpart_first_id", default.first_id),
    )
}

/// The notation a project file's text gives, or `None` when it is not a JSON
/// object.
pub(super) fn unit_notation_from_source(source: &str) -> Option<UnitNotation> {
    serde_json::from_str(source)
        .ok()
        .map(|project| unit_notation(&project))
}

/// The notation of one project, or `None` when its file cannot be read.
pub(super) fn unit_notation_of_project(owner: &SchematicOwnership) -> Option<UnitNotation> {
    unit_notation_from_source(&std::fs::read_to_string(&owner.project_file).ok()?)
}

/// The notation of the project that owns `schematic`, or the one all projects
/// sharing it agree on.
pub(super) fn agreed_unit_notation(schematic: &Path) -> Option<UnitNotation> {
    let owners = resolve_schematic_owners(schematic).ok()?;
    let mut notations = owners.iter().map(unit_notation_of_project);
    let first = notations.next()??;
    notations.all(|other| other == Some(first)).then_some(first)
}

/// [`agreed_unit_notation`], or KiCad's defaults.
pub(super) fn unit_notation_or_default(schematic: &Path) -> UnitNotation {
    agreed_unit_notation(schematic).unwrap_or_default()
}
