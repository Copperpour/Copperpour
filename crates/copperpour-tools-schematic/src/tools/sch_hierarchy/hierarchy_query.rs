//! `get_sheet_hierarchy` — the recursive hierarchy and page-number query.

use super::sheet_files::{owner_project_name, parent_dir, sheet_json, MAX_HIERARCHY_DEPTH};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{get_path, opt_str, project_name_for, ToolContext};
use copperpour_schematic_editor as cse;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) async fn handle_get_sheet_hierarchy(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let root_path = get_path(args, "schematic")?;
    if !root_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&root_path),
            format!("Schematic '{}' not found", root_path.display()),
        ));
    }
    let project_name = opt_str(args, "project_name")
        .map(str::to_string)
        .unwrap_or_else(|| {
            owner_project_name(&root_path).unwrap_or_else(|| project_name_for(&root_path))
        });

    let mut visited = HashSet::new();
    let tree = build_hierarchy_node(&root_path, &project_name, 0, &mut visited)?;
    Ok(CallToolResult::json(&tree))
}

pub(crate) fn build_hierarchy_node(
    path: &Path,
    project_name: &str,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
) -> anyhow::Result<Value> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

    if depth > MAX_HIERARCHY_DEPTH {
        return Ok(json!({
            "file": path.display().to_string(),
            "error": "max hierarchy depth exceeded — possible reference cycle",
            "children": []
        }));
    }
    if !visited.insert(canon.clone()) {
        return Ok(json!({
            "file": path.display().to_string(),
            "error": "cycle detected — this file is already an ancestor in this tree",
            "children": []
        }));
    }

    let sch = match cse::Schematic::load(path) {
        Ok(s) => s,
        Err(e) => {
            visited.remove(&canon);
            return Ok(json!({
                "file": path.display().to_string(),
                "error": format!("failed to load: {}", e),
                "children": []
            }));
        }
    };

    let dir = parent_dir(path);
    let mut children = Vec::new();
    for sheet in sch.sheets.iter() {
        let child_path = dir.join(sheet.file());
        let mut node = sheet_json(sheet, project_name);
        if child_path.exists() {
            let sub = build_hierarchy_node(&child_path, project_name, depth + 1, visited)?;
            node["children"] = sub["children"].clone();
            if let Some(err) = sub.get("error") {
                node["error"] = err.clone();
            }
        } else {
            node["children"] = json!([]);
            node["error"] = json!("child file not found on disk");
        }
        children.push(node);
    }
    visited.remove(&canon);

    Ok(json!({
        "file": path.display().to_string(),
        "children": children
    }))
}
