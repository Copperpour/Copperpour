//! `batch_edit_schematic_components`: property/field/DNP edits planned in
//! memory, committed once, verified by readback. Also hosts the test-only
//! fault-injection hooks and the committed-DNP readback.

use super::place::placement_error_message;
use crate::mcp::protocol::CallToolResult;
use crate::tools::get_path;
use crate::tools::invalid_arg;
use crate::tools::require_array;
use crate::tools::sch_components::ComponentMutationIntent;
use crate::tools::sch_components::component_blocks;
use crate::tools::sch_components::dnp_property_refusal;
use crate::tools::sch_components::field_placement_unit;
use crate::tools::sch_components::is_dnp_property;
use crate::tools::sch_components::new_quoted_field_refusal;
use crate::tools::sch_components::plan_batch_field_placements;
use crate::tools::sch_components::set_dnp_attribute;
use crate::tools::sch_components::set_property_value;
use crate::tools::sch_components::style_source;
use crate::tools::sch_components::validate_field_placement_unit_scope;
use crate::tools::sch_components::verify_component_mutation_intents;
use copperpour_schematic_editor as cse;
use copperpour_sexp::writer::read_consistent;
use copperpour_sexp::writer::write_atomic_if_unchanged;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashSet;

pub(super) async fn handle_batch_edit(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let edits_arr = match require_array(args, "edits") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };

    let create_missing = match args.get("create_missing") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Ok(invalid_arg("create_missing", "must be a boolean")),
    };

    // A property named DNP anywhere refuses the whole batch before anything
    // is read for writing; no other entry is applied.
    for (index, edit_spec) in edits_arr.iter().enumerate() {
        if let Some(name) = edit_spec["fields"]
            .as_object()
            .and_then(|fields| fields.keys().find(|name| is_dnp_property(name)))
        {
            return Ok(invalid_arg(
                &format!("edits[{index}].fields"),
                dnp_property_refusal(name),
            ));
        }
    }

    let expected = read_consistent(&sch_path)?;
    // Without `create_missing` no field is created.
    for (index, edit_spec) in edits_arr.iter().enumerate().filter(|_| create_missing) {
        let Some(reference) = edit_spec["reference"].as_str() else {
            continue;
        };
        if let Some(refusal) =
            new_quoted_field_refusal(&expected, edit_spec["fields"].as_object(), || {
                component_blocks(&expected, reference)
            })
        {
            return Ok(invalid_arg(&format!("edits[{index}].fields"), refusal));
        }
    }
    let mut content = expected.clone();
    let mut changed: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut seen_assignments = HashSet::new();
    let mut dnp_references = HashSet::new();
    let mut updated_unit_copies = 0;
    let mut created_unit_copies = 0;
    // (index into `changed`, reference, requested state) for the readback.
    let mut dnp_writes: Vec<(usize, String, bool)> = Vec::new();
    let mut placement_writes: Vec<(usize, String, ComponentMutationIntent)> = Vec::new();
    let mut placement_assignments = HashSet::new();
    let mut final_fields: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut final_dnp = BTreeMap::new();

    for (index, edit_spec) in edits_arr.iter().enumerate() {
        let source = match style_source(&sch_path, &expected, edit_spec, Some(index)) {
            Ok(source) => source,
            Err(error) => return Ok(error),
        };
        let reference = match edit_spec["reference"].as_str() {
            Some(r) => r,
            None => {
                errors.push("Missing 'reference' in edit spec".into());
                continue;
            }
        };

        if let Err(error) = validate_field_placement_unit_scope(
            edit_spec,
            edit_spec["dnp"].as_bool().map(|_| "dnp"),
        ) {
            errors.push(format!(
                "'{reference}': {}",
                placement_error_message(&error)
            ));
            continue;
        }

        let places_fields = edit_spec["field_placements"].is_object() || source.is_some();
        if places_fields && let Err(error) = field_placement_unit(edit_spec) {
            errors.push(format!(
                "'{reference}': {}",
                placement_error_message(&error)
            ));
            continue;
        }

        let mut component_changes: Vec<String> = Vec::new();
        let mut field_results = Vec::new();
        let mut updated_fields = BTreeSet::new();
        let mut created_fields = BTreeSet::new();

        // Standard fields, then arbitrary extra fields from the "fields" object.
        // Each is rewritten in every unit's block, which is where a multi-unit
        // part keeps its copies of the value.
        let extra = match edit_spec.get("fields") {
            None | Some(Value::Null) => None,
            Some(Value::Object(fields)) => Some(fields),
            Some(_) => {
                errors.push(format!("'fields' for '{reference}' must be an object"));
                None
            }
        };
        let mut specs: Vec<(String, String, bool)> =
            [("Value", "value"), ("Footprint", "footprint")]
                .into_iter()
                .filter_map(|(field, key)| {
                    edit_spec[key]
                        .as_str()
                        .map(|value| (field.to_string(), value.to_string(), false))
                })
                .collect();

        if let Some(extra) = extra {
            for (name, value) in extra {
                let Some(value) = value.as_str() else {
                    errors.push(format!(
                        "Field '{name}' on '{reference}' must have a string value"
                    ));
                    continue;
                };
                if name == "Reference" {
                    errors.push(format!(
                        "Field 'Reference' on '{reference}' cannot be edited through 'fields'"
                    ));
                    continue;
                }
                let may_create =
                    create_missing && !matches!(name.as_str(), "Value" | "Footprint" | "Datasheet");
                specs.push((name.clone(), value.to_string(), may_create));
            }
        }

        for (field, new_val, may_create) in specs {
            if !seen_assignments.insert((reference.to_string(), field.clone())) {
                errors.push(format!(
                    "Duplicate assignment for field '{field}' on '{reference}'"
                ));
                continue;
            }

            let (next, counts) =
                match set_property_value(&content, reference, &field, &new_val, may_create) {
                    Ok(result) => result,
                    Err(error) => {
                        errors.push(error.to_string());
                        continue;
                    }
                };
            content = next;
            final_fields
                .entry(reference.to_owned())
                .or_default()
                .insert(field.clone(), new_val.clone());
            updated_unit_copies += counts.updated;
            created_unit_copies += counts.added;
            if counts.updated > 0 {
                updated_fields.insert(field.clone());
            }
            if counts.added > 0 {
                created_fields.insert(field.clone());
            }
            let units = counts.updated + counts.added;
            component_changes.push(if units > 1 {
                format!("{} → {} ({} units)", field, new_val, units)
            } else {
                format!("{} → {}", field, new_val)
            });
            field_results.push(json!({
                "name": field,
                "value": new_val,
                "updated_units": counts.updated,
                "created_units": counts.added
            }));
        }

        let requested_dnp = match edit_spec.get("dnp") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(dnp)) => Some(*dnp),
            Some(_) => {
                errors.push(format!("'dnp' for '{reference}' must be a boolean"));
                None
            }
        };
        let mut applied_dnp = None;
        if let Some(dnp) = requested_dnp {
            if !dnp_references.insert(reference.to_string()) {
                errors.push(format!("Duplicate assignment for 'dnp' on '{reference}'"));
            } else {
                match set_dnp_attribute(&content, reference, dnp) {
                    Ok((next, units)) => {
                        content = next;
                        applied_dnp = Some(dnp);
                        final_dnp.insert(reference.to_owned(), dnp);
                        let state = if dnp { "yes" } else { "no" };
                        component_changes.push(if units > 1 {
                            format!("dnp → {state} ({units} units)")
                        } else {
                            format!("dnp → {state}")
                        });
                    }
                    Err(error) => errors.push(format!("dnp on '{reference}': {error}")),
                }
            }
        }

        if places_fields {
            let mut candidate = content.clone();
            match plan_batch_field_placements(
                &sch_path,
                &mut candidate,
                reference,
                edit_spec,
                source,
            ) {
                Ok(plan) => {
                    errors.extend(
                        plan.errors
                            .into_iter()
                            .map(|why| format!("'{reference}': {why}")),
                    );
                    let keys = plan.intent.placement_keys();
                    if keys.iter().any(|key| placement_assignments.contains(key)) {
                        errors.push(format!("Duplicate field placement assignment on '{reference}'; placements in this entry were not applied"));
                    } else if !plan.changes.is_empty() {
                        placement_assignments.extend(keys);
                        content = candidate;
                        component_changes.extend(plan.changes);
                        placement_writes.push((changed.len(), reference.to_owned(), plan.intent));
                    }
                }
                Err(failure) if failure.abort_batch => return Ok(failure.error),
                Err(failure) => errors.push(format!(
                    "'{reference}': {}",
                    placement_error_message(&failure.error)
                )),
            }
        }

        if !component_changes.is_empty() {
            if let Some(dnp) = applied_dnp {
                dnp_writes.push((changed.len(), reference.to_string(), dnp));
            }
            changed.push(json!({
                "reference": reference,
                "changes": component_changes,
                "fields": field_results,
                "updated_fields": updated_fields,
                "created_fields": created_fields
            }));
        }
    }

    let placement_intents: Vec<_> = placement_writes
        .iter()
        .map(|(_, reference, intent)| {
            intent.clone().with_batch_updates(
                final_fields.get(reference).unwrap_or(&BTreeMap::new()),
                final_dnp.get(reference).copied(),
            )
        })
        .collect();
    #[cfg(test)]
    let content = apply_batch_placement_prospective_fault(content);
    if !placement_intents.is_empty() {
        // Refuse an unprovable candidate before writing any successful sibling.
        let prospective = cse::Schematic::from_source(&sch_path, content.clone())?;
        if let Err(error) = verify_component_mutation_intents(
            &sch_path,
            &prospective,
            &placement_intents,
            "prospective",
        ) {
            return Ok(error);
        }
    }

    #[cfg(test)]
    let content = apply_batch_write_fault(content);
    write_atomic_if_unchanged(&sch_path, &expected, &content)?;

    // The DNP state reported is the one the saved file holds, read back from
    // it, not the one requested.
    if !dnp_writes.is_empty() || !placement_writes.is_empty() {
        // An uncertain outcome still names what the write carried, so the
        // caller can inspect those entries rather than re-derive them.
        let carried = changed
            .iter()
            .map(|entry| {
                let changes = entry["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{} ({changes})", entry["reference"].as_str().unwrap_or("?"))
            })
            .collect::<Vec<_>>()
            .join("; ");
        let uncertain = |why: String| {
            crate::tools::mutation_outcome_uncertain(
                &sch_path,
                "batch_edit_schematic_components",
                format!("{why}. Entries in the write: {carried}"),
            )
        };
        let committed = match cse::Schematic::load(&sch_path) {
            Ok(committed) => committed,
            Err(error) => {
                return Ok(uncertain(format!(
                    "The written schematic could not be loaded: {error}"
                )));
            }
        };
        let placements = match verify_component_mutation_intents(
            &sch_path,
            &committed,
            &placement_intents,
            "post-commit",
        ) {
            Ok(observations) => observations,
            Err(error) => return Ok(uncertain(placement_error_message(&error))),
        };
        for ((index, _, _), observed) in placement_writes.iter().zip(placements) {
            changed[*index]["unit_count"] = observed["unit_count"].clone();
            changed[*index]["units"] = observed["units"].clone();
        }
        for (index, reference, requested) in dnp_writes {
            match observed_dnp(&committed, &reference) {
                Ok(observed) if observed == requested => changed[index]["dnp"] = json!(observed),
                Ok(observed) => {
                    return Ok(uncertain(format!(
                        "'{reference}' reads back with dnp {observed}, not {requested}"
                    )));
                }
                Err(why) => return Ok(uncertain(why)),
            }
        }
    }

    Ok(CallToolResult::json(&json!({
        "updated_count": changed.len(),
        "updated_unit_copies": updated_unit_copies,
        "created_unit_copies": created_unit_copies,
        "updated": changed,
        "errors": errors
    })))
}

#[cfg(test)]
thread_local! {
    /// One-shot corruption of the text the batch is about to write, so a
    /// test can reach the readback's refusal of a write that did not land.
    pub(crate) static BATCH_WRITE_FAULT: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    pub(super) static BATCH_PLACEMENT_PROSPECTIVE_FAULT: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn apply_batch_placement_prospective_fault(content: String) -> String {
    BATCH_PLACEMENT_PROSPECTIVE_FAULT.with(|fault| match fault.borrow_mut().take() {
        Some((from, to)) => {
            assert!(
                content.contains(&from),
                "prospective fault anchor absent: {from}"
            );
            content.replacen(&from, &to, 1)
        }
        None => content,
    })
}

#[cfg(test)]
fn apply_batch_write_fault(content: String) -> String {
    BATCH_WRITE_FAULT.with(|fault| match fault.borrow_mut().take() {
        Some((from, to)) => {
            assert!(content.contains(&from), "batch fault anchor absent: {from}");
            content.replacen(&from, &to, 1)
        }
        None => content,
    })
}

/// The one native DNP state every placed unit of `reference` holds in
/// `committed`. Units that disagree have no one state, and KiCad's exports
/// disagree about them too: its BOM marks the part DNP while a BOM with DNP
/// exclusion still lists it as fitted.
pub(crate) fn observed_dnp(committed: &cse::Schematic, reference: &str) -> Result<bool, String> {
    let states = committed
        .symbols
        .iter()
        .filter(|symbol| symbol.reference() == Some(reference))
        .map(|symbol| symbol.dnp)
        .collect::<BTreeSet<_>>();
    match states.len() {
        1 => Ok(*states.first().expect("one state")),
        0 => Err(format!(
            "'{reference}' has no placed unit in the written file"
        )),
        _ => Err(format!("the placed units of '{reference}' disagree on dnp")),
    }
}
