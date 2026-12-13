//! `create_schematic` — write a new root schematic file and report which
//! project, if any, owns the directory it lands in.

use crate::mcp::protocol::CallToolResult;
use crate::tools::{get_path, opt_str, ToolContext};
use copperpour_schematic_editor as cse;
use copperpour_sexp::writer::write_new_atomic;
use serde_json::{json, Value};

pub(crate) async fn handle_create_schematic(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "path")?;
    let size = opt_str(args, "size").unwrap_or("A4").to_string();
    let portrait = args["portrait"].as_bool().unwrap_or(false);
    let (w, h) = match paper_dimensions(&size) {
        Ok(dims) => dims,
        Err(e) => return Ok(e),
    };
    let (width_mm, height_mm) = if portrait { (h, w) } else { (w, h) };

    // Build a minimal valid schematic and save via cse's atomic writer.
    let template = crate::tools::blank_schematic_template_with_paper(&size, portrait);
    // Write the template then immediately load/save through cse so the file
    // is normalised to cse's writer output format.
    write_new_atomic(&path, &template)?;
    // The file exists now, so a failure from here on is not a refusal.
    if let Err(error) = cse::Schematic::load(&path).and_then(|sch| sch.overwrite()) {
        let error = anyhow::Error::from(error);
        if crate::tools::readback_mismatch_path(&error).is_some() {
            return Err(error);
        }
        return Ok(crate::tools::mutation_outcome_uncertain(
            &path,
            "create_schematic",
            format!("the created schematic could not be rewritten: {error}"),
        ));
    }
    let ownership = ownership_report(crate::tools::resolve_schematic_ownership(&path));
    Ok(CallToolResult::json(&json!({
        "created": path.display().to_string(),
        "size": size,
        "portrait": portrait,
        "width_mm": width_mm,
        "height_mm": height_mm,
        "ownership": ownership
    })))
}

fn ownership_report(
    resolved: Result<Option<crate::tools::SchematicOwnership>, crate::tools::SchematicTargetError>,
) -> Value {
    match resolved {
        Ok(None) => json!({ "status": "standalone" }),
        Ok(Some(owner)) => json!({
            "status": "owned",
            "project_file": owner.project_file.display().to_string(),
            "root_schematic": owner.root_schematic.display().to_string(),
        }),
        Err(crate::tools::SchematicTargetError::ProjectConflict {
            target,
            roots,
            reason: crate::tools::ProjectConflictReason::Unlinked,
        }) => {
            let candidate_roots: Vec<String> =
                roots.iter().map(|r| r.display().to_string()).collect();
            let next_calls = crate::tools::unlinked_schematic_next_calls(&target, &roots);
            json!({
                "status": "unlinked",
                "candidate_roots": candidate_roots,
                "next_calls": next_calls,
                "note": "This schematic is not linked from any candidate project root. Writes to it will be refused with an ownership conflict until it is linked with add_hierarchical_sheet (or moved outside unrelated projects if it is a standalone schematic)."
            })
        }
        Err(
            ref error @ crate::tools::SchematicTargetError::ProjectConflict {
                ref roots, reason, ..
            },
        ) => {
            let candidate_roots: Vec<String> =
                roots.iter().map(|r| r.display().to_string()).collect();
            let reason_str = match reason {
                crate::tools::ProjectConflictReason::MultipleOwners => "multiple_owners",
                crate::tools::ProjectConflictReason::IncompleteHierarchy => "incomplete_hierarchy",
                crate::tools::ProjectConflictReason::Unlinked => "unlinked",
            };
            json!({
                "status": "conflict",
                "reason": reason_str,
                "candidate_roots": candidate_roots,
                "note": error.to_string(),
            })
        }
        Err(error) => json!({
            "status": "unknown",
            "reason": error.to_string(),
        }),
    }
}

pub(crate) use copperpour_tool_api::tools::title_block_args::{paper_dimensions, PAPER_SIZES};
