//! The text settings a saved sheet takes from its owning project.

use super::{SchematicOwnership, canonical_or_raw, resolve_schematic_ownership};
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
    let settings = read_consistent(&owner.project_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(|| {
            let source = json!({ "project": owner.project_file });
            (source, "unreadable_project")
        })?;
    Ok(Some((owner, settings)))
}

/// The ratios KiCad places the saved sheet's labels and pin text at, and the
/// report of where they come from. A sheet without a project has KiCad's
/// defaults. They are only assumed when its project cannot be told or read.
pub(super) fn saved_label_ratios(path: &Path) -> (LabelRatios, Value) {
    let path = canonical_or_raw(path);
    let (ratios, mut report) = match owning_project(&path) {
        Ok(Some((owner, settings))) => (
            label_ratios(&settings),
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
