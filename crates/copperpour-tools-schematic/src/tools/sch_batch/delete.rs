//! Structural batch deletion of schematic components by reference, and any
//! drawing item by UUID (`batch_delete`), with the schematic-skeleton
//! blocklist.

use crate::mcp::protocol::CallToolResult;
use crate::tools::get_path;
use crate::tools::require_array;
use crate::tools::sch_components::commit_component_deletion;
use crate::tools::sch_components::indexed_uuid_items;
use crate::tools::sch_components::plan_component_and_item_deletions;
use crate::tools::sch_components::ComponentDeleteTargetError;
use copperpour_sexp::schematic::extract_symbol_instances;
use copperpour_sexp::writer::read_consistent;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashSet;

pub(super) async fn handle_batch_delete(
    args: &serde_json::Value,
    ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    handle_structural_batch_delete(args, ctx, true).await
}

// Blocklist of structural forms, not an allowlist of item kinds: deleting a
// drawing item (text, bus, sheet, image, polyline, …) by UUID has always
// worked and must keep working — only the schematic's skeleton is protected.
pub(super) fn is_deletable_schematic_tag(tag: &str) -> bool {
    !matches!(
        tag,
        "version"
            | "generator"
            | "generator_version"
            | "uuid"
            | "paper"
            | "title_block"
            | "lib_symbols"
            | "sheet_instances"
            | "symbol_instances"
            | "embedded_fonts"
    )
}

pub(super) async fn handle_batch_delete_components(
    args: &serde_json::Value,
    ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    handle_structural_batch_delete(args, ctx, false).await
}

pub(super) async fn handle_structural_batch_delete(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
    allow_uuids: bool,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let refs = match require_array(args, "references") {
        Ok(values) => values.clone(),
        Err(_) if allow_uuids => Vec::new(),
        Err(error) => return Ok(error),
    };

    let content = read_consistent(&sch_path)?;
    let tree = match copperpour_sexp::parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(ComponentDeleteTargetError::Stale {
                target: sch_path.display().to_string(),
                reason: error.to_string(),
            }
            .into_result());
        }
    };
    let instances = extract_symbol_instances(&tree);
    let available_references = instances
        .iter()
        .map(|instance| instance.reference.clone())
        .collect::<BTreeSet<_>>();
    let mut reference_by_uuid: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for instance in &instances {
        if let Some(uuid) = &instance.uuid {
            reference_by_uuid
                .entry(uuid.clone())
                .or_default()
                .insert(instance.reference.clone());
        }
    }
    let indexed = match indexed_uuid_items(&sch_path, &content) {
        Ok(indexed) => indexed,
        Err(error) => return Ok(error.into_result()),
    };

    let mut selected_references = Vec::new();
    let mut seen_references = HashSet::new();
    let mut selected_item_uuids = Vec::new();
    let mut seen_item_uuids = HashSet::new();
    let mut errors: Vec<String> = Vec::new();

    for ref_val in &refs {
        let reference = match ref_val.as_str() {
            Some(r) => r,
            None => {
                errors.push("Component reference must be a string".to_owned());
                continue;
            }
        };
        if !available_references.contains(reference) {
            errors.push(format!("Component '{}' not found", reference));
            continue;
        }
        if seen_references.insert(reference.to_owned()) {
            selected_references.push(reference.to_owned());
        }
    }

    if allow_uuids {
        if let Some(uuids) = args["uuids"].as_array() {
            for uuid_value in uuids {
                let Some(uuid) = uuid_value.as_str() else {
                    errors.push("Schematic UUID must be a string".to_owned());
                    continue;
                };
                let Some(item) = indexed.get(uuid) else {
                    let mut error = format!("UUID '{uuid}' not found");
                    // A reference also passed in `references` was found there.
                    if available_references.contains(uuid) && !seen_references.contains(uuid) {
                        error +=
                            &format!("; '{uuid}' is a component reference, pass it in references");
                    }
                    errors.push(error);
                    continue;
                };
                if !is_deletable_schematic_tag(&item.kind) {
                    errors.push(format!(
                        "UUID '{}' belongs to protected schematic structure '{}'",
                        uuid, item.kind
                    ));
                    continue;
                }
                if item.kind == "symbol" {
                    let Some(references) = reference_by_uuid.get(uuid) else {
                        return Ok(ComponentDeleteTargetError::Stale {
                            target: format!("schematic symbol UUID {uuid}"),
                            reason: "the symbol has no structural reference identity".to_owned(),
                        }
                        .into_result());
                    };
                    if references.len() != 1 {
                        return Ok(ComponentDeleteTargetError::Ambiguous {
                            target: format!("schematic symbol UUID {uuid}"),
                            candidates: references.iter().cloned().collect(),
                        }
                        .into_result());
                    }
                    let reference = references.iter().next().expect("one reference").clone();
                    if seen_references.insert(reference.clone()) {
                        selected_references.push(reference);
                    }
                } else if seen_item_uuids.insert(uuid.to_owned()) {
                    selected_item_uuids.push(uuid.to_owned());
                }
            }
        }
    }

    if selected_references.is_empty() && selected_item_uuids.is_empty() {
        return Ok(ComponentDeleteTargetError::Stale {
            target: sch_path.display().to_string(),
            reason: if errors.is_empty() {
                "no schematic items were selected".to_owned()
            } else {
                errors.join("; ")
            },
        }
        .into_result());
    }

    let plan = match plan_component_and_item_deletions(
        &sch_path,
        &content,
        &selected_references,
        &selected_item_uuids,
    ) {
        Ok(plan) => plan,
        Err(error) => return Ok(error.into_result()),
    };
    let outcome = match commit_component_deletion(&sch_path, plan)? {
        Ok(outcome) => outcome,
        Err(refusal) => return Ok(refusal),
    };

    let deleted_references = selected_references
        .into_iter()
        .filter(|reference| outcome.units_by_reference.contains_key(reference))
        .collect::<Vec<_>>();
    let deleted_items = selected_item_uuids
        .into_iter()
        .filter(|uuid| outcome.item_uuids.contains(uuid))
        .collect::<Vec<_>>();
    let deleted_components = deleted_references
        .iter()
        .map(|reference| {
            let unit_uuids = &outcome.units_by_reference[reference];
            json!({
                "reference": reference,
                "deleted_units": unit_uuids.len(),
                "deleted_unit_uuids": unit_uuids
            })
        })
        .collect::<Vec<_>>();
    let deleted = deleted_references
        .iter()
        .cloned()
        .chain(deleted_items.iter().cloned())
        .collect::<Vec<_>>();

    Ok(CallToolResult::json(&json!({
        "deleted_count": deleted.len(),
        "deleted": deleted,
        "deleted_components": deleted_components,
        "deleted_item_uuids": deleted_items,
        "removed_no_connects_count": outcome.marker_uuids.len(),
        "removed_no_connect_uuids": outcome.marker_uuids,
        "junctions_added_count": outcome.added_junctions.len(),
        "junctions_added_uuids": outcome.added_junctions,
        "junctions_pruned_count": outcome.pruned_junctions.len(),
        "junctions_pruned_uuids": outcome.pruned_junctions,
        "errors": errors
    })))
}
