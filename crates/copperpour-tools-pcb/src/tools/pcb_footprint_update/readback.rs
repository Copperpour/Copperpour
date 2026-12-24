use super::apply::{TextEffects, text_effects};
use super::normalize::{changed_domains, degrees_modulo, normalized_items};
use super::plan::{ChangedDomain, PlannedUpdate, PreservedState, UpdatePlan};
use crate::mcp::protocol::CallToolResult;
use anyhow::Context;
use copperpour_ipc::proto::kiapi;
use prost::Message;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The update KiCad committed, though `reason` keeps the board from proving
/// it applied.
pub(super) fn uncertain_after_commit(board: &Path, reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
            operation: "update_footprints_from_library".to_string(),
            path: board.display().to_string(),
            reason: reason.clone(),
        },
        format!(
            "KiCad committed the footprint library update, but {reason}. Inspect the board in \
             KiCad (Ctrl-Z reverses the whole update) before retrying."
        ),
    )
}

/// The `Reference field of C1` entries whose reset effects the board read
/// after the commit does not hold.
pub(super) fn text_effects_not_held(
    footprints: &[prost_types::Any],
    changes: &[PlannedUpdate],
) -> Vec<String> {
    let wanted = changes
        .iter()
        .filter(|change| !change.text_effects.is_empty())
        .map(|change| change.reference.as_str())
        .collect::<BTreeSet<_>>();
    let read: BTreeMap<String, kiapi::board::types::FootprintInstance> = footprints
        .iter()
        .filter_map(|item| {
            kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()
        })
        .map(|instance| {
            (
                copperpour_ipc::builders::field_text(instance.reference_field.as_ref()).to_string(),
                instance,
            )
        })
        .filter(|(reference, _)| wanted.contains(reference.as_str()))
        .collect();
    let mut missing = Vec::new();
    for change in changes {
        for effects in &change.text_effects {
            let held = read
                .get(&change.reference)
                .and_then(|instance| effects.field.of(instance))
                .and_then(|field| text_effects(field).ok())
                .is_some_and(|observed| effects_match(&observed, &effects.after));
            if !held {
                missing.push(format!("{} field of {}", effects.field, change.reference));
            }
        }
    }
    missing
}

/// The references of the footprints whose net-tie pad groups the update
/// changes and the board read after the commit does not hold as sent, the
/// footprints found by KIID, which the update keeps.
pub(super) fn net_ties_not_held(
    footprints: &[prost_types::Any],
    changes: &[PlannedUpdate],
) -> Vec<String> {
    let read: BTreeMap<String, kiapi::board::types::FootprintInstance> = footprints
        .iter()
        .filter_map(|item| {
            kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()
        })
        .filter_map(|instance| Some((instance.id.as_ref()?.value.clone(), instance)))
        .collect();
    changes
        .iter()
        .filter(|change| change.changed_domains.contains(&ChangedDomain::NetTies))
        .filter(|change| {
            read.get(&change.kiid)
                .and_then(|instance| instance.definition.as_ref())
                .is_none_or(|definition| definition.net_ties != change.net_ties)
        })
        .map(|change| change.reference.clone())
        .collect()
}

/// Confirm the changed library domains, independently of instance
/// preservation. KiCad may accept a replacement without keeping its changes.
fn verify_changed_domains(
    observed: &prost_types::Any,
    item: &prost_types::Any,
    change: &PlannedUpdate,
) -> anyhow::Result<()> {
    use kiapi::board::types::FootprintInstance;

    let observed = FootprintInstance::decode(observed.value.as_slice())?;
    let expected = FootprintInstance::decode(item.value.as_slice())?;
    let differences = changed_domains(&observed, &expected)
        .with_context(|| format!("could not compare library changes on {}", change.reference))?;
    // Text effects and net ties have separate comparisons.
    let mut missing: Vec<_> = differences
        .intersection(&change.changed_domains)
        .filter(|domain| !matches!(domain, ChangedDomain::TextEffects | ChangedDomain::NetTies))
        .collect();
    let expectation =
        if change.verify_reloaded_graphics && differences.contains(&ChangedDomain::Graphics) {
            missing.push(&ChangedDomain::Graphics);
            "sent library replacement"
        } else {
            "planned library changes"
        };
    anyhow::ensure!(
        missing.is_empty(),
        "updated footprint '{}' (KIID '{}') does not hold the {expectation} in {missing:?}",
        change.reference,
        change.kiid
    );
    Ok(())
}

pub(super) fn verify_refresh(
    footprints: &[prost_types::Any],
    plan: &mut UpdatePlan,
    expects_parent_fields: bool,
) -> Vec<(usize, String)> {
    let by_kiid: BTreeMap<_, _> = footprints
        .iter()
        .filter_map(|item| {
            let instance =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()?;
            Some((instance.id?.value, item))
        })
        .collect();
    let mut failures = Vec::new();
    for (index, (change, expected)) in plan
        .changes
        .iter_mut()
        .zip(&plan.prepared_items)
        .enumerate()
    {
        let result = (|| {
            let observed = by_kiid.get(&change.kiid).copied().ok_or_else(|| {
                format!(
                    "updated footprint '{}' (KIID '{}') was not found in post-commit readback",
                    change.reference, change.kiid
                )
            })?;
            let observed_items = std::slice::from_ref(observed);
            let effects = text_effects_not_held(observed_items, std::slice::from_ref(change));
            if !effects.is_empty() {
                return Err(format!(
                    "the board read after the commit does not hold the reset text effects of {}",
                    effects.join(", ")
                ));
            }
            if !net_ties_not_held(observed_items, std::slice::from_ref(change)).is_empty() {
                return Err(format!(
                    "the board read after the commit does not hold the library's \
                     net-tie pad groups on {}",
                    change.reference
                ));
            }
            verify_post_commit_readback(
                observed_items,
                std::slice::from_mut(change),
                expects_parent_fields,
            )?;
            verify_changed_domains(observed, expected, change).map_err(|error| format!("{error:#}"))
        })();
        if let Err(reason) = result {
            failures.push((index, reason));
        }
    }
    failures
}

/// Verifies every updated footprint against the fresh post-commit board
/// readback (#85): target KIID presence, footprint container `parent` KIID,
/// child `parent` KIIDs regenerated by KiCad 10.0.6+, and observed
/// `PreservedState`. Replaces each `change.preserved` with the observed value
/// so the applied response never echoes request state as readback evidence.
pub(super) fn verify_post_commit_readback(
    footprints: &[prost_types::Any],
    changes: &mut [PlannedUpdate],
    expects_parent_fields: bool,
) -> std::result::Result<(), String> {
    let read: BTreeMap<String, kiapi::board::types::FootprintInstance> = footprints
        .iter()
        .filter_map(|item| {
            kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()
        })
        .filter_map(|instance| Some((instance.id.as_ref()?.value.clone(), instance)))
        .collect();

    for change in changes {
        let Some(observed) = read.get(&change.kiid) else {
            return Err(format!(
                "updated footprint '{}' (KIID '{}') was not found in post-commit readback",
                change.reference, change.kiid
            ));
        };
        if observed.parent != change.before.parent {
            let before_parent = change
                .before
                .parent
                .as_ref()
                .map(|id| id.value.as_str())
                .unwrap_or("<none>");
            let after_parent = observed
                .parent
                .as_ref()
                .map(|id| id.value.as_str())
                .unwrap_or("<none>");
            return Err(format!(
                "updated footprint '{}' changed its parent KIID in post-commit readback \
                 ('{before_parent}' -> '{after_parent}')",
                change.reference
            ));
        }
        let expect_child_parents = expects_parent_fields || has_any_child_parent(&change.before);
        let mismatches = child_parent_mismatches(observed, &change.kiid, expect_child_parents);
        if !mismatches.is_empty() {
            return Err(format!(
                "updated footprint '{}' has unexpected child parent KIIDs in post-commit \
                 readback: {}",
                change.reference,
                mismatches.join("; ")
            ));
        }
        if let Some(expected) = &change.expected_pads {
            let matches = observed.definition.as_ref().is_some_and(|definition| {
                normalized_items(definition, "Pad").is_ok_and(|pads| expected.contains(&pads))
            });
            if !matches {
                return Err(format!(
                    "updated footprint '{}' does not hold the planned pad definitions in post-commit readback",
                    change.reference
                ));
            }
        }
        if let Some(expected) = &change.expected_rule_areas {
            let matches = observed.definition.as_ref().is_some_and(|definition| {
                normalized_items(definition, "Zone").is_ok_and(|zones| &zones == expected)
            });
            if !matches {
                return Err(format!(
                    "updated footprint '{}' does not hold the planned rule areas in post-commit readback",
                    change.reference
                ));
            }
        }
        let observed_preserved = PreservedState::derive(&change.before, observed, &change.old_nets);
        let lost = change.preserved.lost_fields(&observed_preserved);
        change.preserved = observed_preserved;
        if !lost.is_empty() {
            return Err(format!(
                "updated footprint '{}' did not preserve {} in post-commit readback",
                change.reference,
                lost.join(", ")
            ));
        }
    }
    Ok(())
}

pub(super) fn check_child_parent(
    mismatches: &mut Vec<String>,
    label: &str,
    parent: Option<&kiapi::common::types::Kiid>,
    expected_kiid: &str,
    require_present: bool,
) {
    match parent {
        Some(actual) if actual.value == expected_kiid => {}
        Some(actual) => mismatches.push(format!(
            "{label} parent is '{}' (expected '{expected_kiid}')",
            actual.value
        )),
        None if require_present => mismatches.push(format!(
            "{label} parent is missing (expected '{expected_kiid}')"
        )),
        None => {}
    }
}

pub(super) fn visit_child_parents(
    instance: &kiapi::board::types::FootprintInstance,
    mut visit: impl FnMut(std::result::Result<(&str, Option<&kiapi::common::types::Kiid>), String>),
) {
    for (name, field) in [
        ("reference field", &instance.reference_field),
        ("value field", &instance.value_field),
        ("datasheet field", &instance.datasheet_field),
        ("description field", &instance.description_field),
    ] {
        if let Some(text) = field.as_ref().and_then(|field| field.text.as_ref()) {
            visit(Ok((name, text.parent.as_ref())));
        }
    }
    let Some(definition) = instance.definition.as_ref() else {
        visit(Err("footprint definition is missing".to_string()));
        return;
    };
    for item in &definition.items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            match kiapi::board::types::Pad::decode(item.value.as_slice()) {
                Ok(pad) => {
                    let pad_label = format!("pad '{}'", pad.number);
                    visit(Ok((&pad_label, pad.parent.as_ref())));
                    if let Some(stack) = pad.pad_stack.as_ref() {
                        for layer in &stack.copper_layers {
                            for (index, shape) in layer.custom_shapes.iter().enumerate() {
                                let shape_label =
                                    format!("pad '{}' custom shape {index}", pad.number);
                                visit(Ok((&shape_label, shape.parent.as_ref())));
                            }
                        }
                    }
                }
                Err(error) => visit(Err(format!("undecodable pad: {error}"))),
            }
        } else if item
            .type_url
            .ends_with("kiapi.board.types.BoardGraphicShape")
        {
            match kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()) {
                Ok(shape) => visit(Ok(("graphic shape", shape.parent.as_ref()))),
                Err(error) => visit(Err(format!("undecodable graphic shape: {error}"))),
            }
        } else if item.type_url.ends_with("kiapi.board.types.BoardText") {
            match kiapi::board::types::BoardText::decode(item.value.as_slice()) {
                Ok(text) => visit(Ok(("user text", text.parent.as_ref()))),
                Err(error) => visit(Err(format!("undecodable user text: {error}"))),
            }
        } else if item.type_url.ends_with("kiapi.board.types.Field") {
            match kiapi::board::types::Field::decode(item.value.as_slice()) {
                Ok(field) => {
                    if let Some(text) = field.text.as_ref() {
                        let label = format!("custom field '{}'", field.name);
                        visit(Ok((&label, text.parent.as_ref())));
                    }
                }
                Err(error) => visit(Err(format!("undecodable custom field: {error}"))),
            }
        } else if item.type_url.ends_with("kiapi.board.types.ReferencePoint") {
            match kiapi::board::types::ReferencePoint::decode(item.value.as_slice()) {
                Ok(point) => visit(Ok(("reference point", point.parent.as_ref()))),
                Err(error) => visit(Err(format!("undecodable reference point: {error}"))),
            }
        }
        // Other child kinds (zones, dimensions, text boxes, barcodes, tables)
        // are refused in library sources by `validate_supported_children`.
    }
}

pub(super) fn has_any_child_parent(instance: &kiapi::board::types::FootprintInstance) -> bool {
    let mut found = false;
    visit_child_parents(instance, |entry| {
        if let Ok((_, Some(_))) = entry {
            found = true;
        }
    });
    found
}

/// Returns a description of every child whose `parent` KIID does not match
/// `expected_kiid` (or is `None` when `require_present` is true).
pub(super) fn child_parent_mismatches(
    instance: &kiapi::board::types::FootprintInstance,
    expected_kiid: &str,
    require_present: bool,
) -> Vec<String> {
    let mut mismatches = Vec::new();
    visit_child_parents(instance, |entry| match entry {
        Ok((label, parent)) => {
            check_child_parent(
                &mut mismatches,
                label,
                parent,
                expected_kiid,
                require_present,
            );
        }
        Err(error) => mismatches.push(error),
    });
    mismatches
}

/// Equal at KiCad's nm resolution, with angles compared modulo 360° (modulo
/// 180° when both sides keep upright).
pub(super) fn effects_match(observed: &TextEffects, expected: &TextEffects) -> bool {
    let nm = |mm: f64| (mm * 1e6).round();
    let same = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(a, b)| nm(*a) == nm(*b));
    let period = if observed.keep_upright && expected.keep_upright {
        180.0
    } else {
        360.0
    };
    let angle = |degrees: f64| (degrees_modulo(degrees, period) * 1e6).round();
    same(&observed.position_mm, &expected.position_mm)
        && same(&observed.size_mm, &expected.size_mm)
        && observed.thickness_mm.map(nm) == expected.thickness_mm.map(nm)
        && angle(observed.angle_degrees) == angle(expected.angle_degrees)
        && observed.bold == expected.bold
        && observed.italic == expected.italic
        && observed.mirrored == expected.mirrored
        && observed.keep_upright == expected.keep_upright
        && observed.horizontal_alignment == expected.horizontal_alignment
        && observed.vertical_alignment == expected.vertical_alignment
}
