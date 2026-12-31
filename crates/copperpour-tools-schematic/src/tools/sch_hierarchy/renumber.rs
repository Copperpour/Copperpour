//! `renumber_sheet_pages` — project-wide sheet page renumbering.

use super::sheet_files::{
    ensure_source_root_uuid, locate_sheet_parents, page_allocation_conflict, parent_dir,
};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{ToolContext, get_path, opt_str};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    FileTransition, ItemId, SchematicCommand, commit_file_transaction, prepare_command,
    read_consistent,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) async fn handle_renumber_sheet_pages(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let root_path = get_path(args, "schematic")?;
    if !root_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&root_path),
            format!("Schematic '{}' not found", root_path.display()),
        ));
    }

    // Page paths are hierarchical instance paths rooted at the root sheet's
    // UUID ("/<root-uuid>", then "/<root-uuid>/<sheet-uuid>" one level down),
    // matching what eeschema writes.
    let root_before = read_consistent(&root_path)?;
    let (root_base, root_uuid) = ensure_source_root_uuid(&root_before)?;
    let parents = match locate_sheet_parents(&root_path, &root_uuid, opt_str(args, "project_name"))
    {
        Ok(parents) => parents,
        Err(error) => return Ok(error),
    };
    // Pages follow one project's whole tree, so a shared sheet has no order of its own.
    let [located] = parents.as_slice() else {
        let names: Vec<&str> = parents.iter().map(|p| p.project_name.as_str()).collect();
        return Ok(page_allocation_conflict(
            &root_path,
            format!(
                "The projects {} place '{}'; call renumber_sheet_pages on each project's root \
                 schematic. Nothing was written.",
                names.join(" and "),
                root_path.display()
            ),
        ));
    };
    let project_name = located.project_name.clone();
    let root_prefix = match located.single_instance_path(&root_path, "renumbering sheet pages") {
        Ok(path) => path,
        Err(error) => return Ok(error),
    };

    let mut next_page = 2u32; // page 1 is always the root, left untouched
    let mut renumbered = Vec::new();
    let mut files = Vec::new();
    collect_renumbered_pages(
        &root_path,
        &root_prefix,
        &mut next_page,
        &mut renumbered,
        &mut HashSet::new(),
        &mut files,
    )?;
    // One transition per file. A file placed more than once is walked once
    // per placement and takes every placement's page in one write; a second
    // transition on the same file would be refused as a duplicate target.
    let mut transitions = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let root =
            (index == 0).then_some((root_before.as_str(), root_base.as_str(), root_uuid.as_str()));
        transitions.extend(renumber_file_transition(file, &project_name, root)?);
    }
    if !transitions.is_empty() {
        commit_file_transaction(parent_dir(&root_path), transitions)?;
    }

    Ok(CallToolResult::json(&json!({
        "renumbered_count": renumbered.len(),
        "pages": renumbered
    })))
}

/// The pages a renumbering gives the sheets of one file: one per placement of
/// the file, each at the instance path of that placement.
struct RenumberedPages {
    path: PathBuf,
    canonical: PathBuf,
    /// The sheet's uuid, the file's instance path, the page.
    pages: Vec<(String, String, String)>,
}

/// Walk the hierarchy depth-first in file order, numbering every sheet
/// instance from `next_page`, and gather each file's pages. A file placed
/// more than once is walked once per placement, so each placement's sheets
/// get pages of their own.
fn collect_renumbered_pages(
    path: &Path,
    hier_prefix: &str,
    next_page: &mut u32,
    renumbered: &mut Vec<Value>,
    visited: &mut HashSet<PathBuf>,
    files: &mut Vec<RenumberedPages>,
) -> anyhow::Result<()> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon.clone()) {
        return Ok(()); // cycle guard — already on this DFS path, skip
    }
    let sch = cse::Schematic::load(path)?;
    let dir = parent_dir(path);
    let index = match files.iter().position(|file| file.canonical == canon) {
        Some(index) => index,
        None => {
            files.push(RenumberedPages {
                path: path.to_path_buf(),
                canonical: canon.clone(),
                pages: Vec::new(),
            });
            files.len() - 1
        }
    };

    for sheet in sch.sheets.iter() {
        let page = next_page.to_string();
        *next_page += 1;
        let child_prefix = format!("{}/{}", hier_prefix, sheet.uuid);
        files[index]
            .pages
            .push((sheet.uuid.clone(), hier_prefix.to_owned(), page.clone()));
        renumbered.push(json!({
            "sheet_name": sheet.name(),
            "file": sheet.file(),
            "path": child_prefix,
            "page": page
        }));

        let child_path = dir.join(sheet.file());
        if child_path.exists() {
            collect_renumbered_pages(
                &child_path,
                &child_prefix,
                next_page,
                renumbered,
                visited,
                files,
            )?;
        }
    }
    visited.remove(&canon);
    Ok(())
}

/// The transition that writes `file`'s pages, or `None` when every sheet in
/// it records them already. The root's `source_override` is the text read
/// before the walk, that text with its uuid ensured, and the uuid.
fn renumber_file_transition(
    file: &RenumberedPages,
    project_name: &str,
    source_override: Option<(&str, &str, &str)>,
) -> anyhow::Result<Option<FileTransition>> {
    let loaded_before = source_override
        .map(|(before, _, _)| before.to_owned())
        .unwrap_or(read_consistent(&file.path)?);
    let command_source = source_override
        .map(|(_, base, _)| base)
        .unwrap_or(loaded_before.as_str());
    let mut sch = cse::Schematic::load(&file.path)?;
    if let Some((_, _, root_uuid)) = source_override {
        sch.uuid = Some(root_uuid.to_owned());
    }
    let mut changed_ids = Vec::new();
    for (sheet_uuid, hier_prefix, page) in &file.pages {
        let Some(sheet) = sch.sheets.by_uuid_mut(sheet_uuid) else {
            continue;
        };
        if sheet.page_at(project_name, hier_prefix) == Some(page.as_str()) {
            continue;
        }
        sheet.set_page(project_name, hier_prefix, page);
        let id = ItemId::new(sheet_uuid.clone())?;
        if !changed_ids.contains(&id) {
            changed_ids.push(id);
        }
    }

    let replacement = if changed_ids.is_empty() {
        command_source.to_owned()
    } else {
        let command = SchematicCommand::replace_items_from_document(
            command_source,
            &sch.to_source(),
            changed_ids,
            "Renumber hierarchical sheets",
        )?;
        prepare_command(&file.path, command_source, &command)?.0
    };
    Ok((replacement != loaded_before)
        .then(|| FileTransition::replace(&file.path, loaded_before, replacement)))
}
