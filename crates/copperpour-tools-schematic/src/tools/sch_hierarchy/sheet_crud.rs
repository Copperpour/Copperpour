//! Sheet lifecycle handlers: `add_hierarchical_sheet`, `edit_sheet`,
//! `move_sheet`, `delete_sheet` and `duplicate_sheet`.

use super::sheet_files::{
    ChildLink, ChildPatch, FilesBelow, NewSheetPlace, SheetMutationIntent, argument_refusal,
    commit_edited_sheet_item, commit_edited_sheet_item_with_children,
    commit_verified_sheet_mutation, ensure_hierarchy_root_footer, ensure_source_root_uuid,
    files_below, is_valid_relative_sheet_file, joins_transaction, locate_sheet_parents,
    new_sheet_block, owner_project_names, page_allocation_conflict, parent_dir,
    places_for_new_sheet, regenerate_item_uuids, remaining_child_links, replace_source_root_uuid,
    resolve_edit_sheet_project_name, sheet_json, sheet_not_found, verify_new_sheet,
};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{
    ToolContext, get_path, invalid_arg, opt_bool_flag, opt_f64, opt_positive_f64, opt_str,
    require_f64, require_str,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::schematic::HierarchicalSheetSpec;
use copperpour_sexp::writer::read_consistent;
use copperpour_sexp::{
    FileTransition, ItemAnchor, ItemId, SchematicCommand, commit_file_transaction, prepare_command,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) async fn handle_add_hierarchical_sheet(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let parent_path = get_path(args, "schematic")?;
    let sheet_file = match require_str(args, "sheet_file") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let sheet_name = opt_str(args, "sheet_name").unwrap_or("Sheet").to_string();
    let x = opt_f64(args, "x").unwrap_or(50.0);
    let y = opt_f64(args, "y").unwrap_or(50.0);
    let width = match opt_positive_f64(args, "width") {
        Ok(width) => width.unwrap_or(80.0),
        Err(error) => return Ok(error),
    };
    let height = match opt_positive_f64(args, "height") {
        Ok(height) => height.unwrap_or(50.0),
        Err(error) => return Ok(error),
    };
    let dir = parent_dir(&parent_path);
    let child_path = dir.join(&sheet_file);

    if !is_valid_relative_sheet_file(&sheet_file) {
        return Ok(argument_refusal(
            "sheet_file",
            "sheet_file must be a relative .kicad_sch path without parent traversal",
        ));
    }
    if !child_path.parent().is_some_and(Path::is_dir) {
        return Ok(argument_refusal(
            "sheet_file",
            "The child sheet directory does not exist",
        ));
    }
    if crate::tools::same_schematic_document(&child_path, &parent_path) {
        return Ok(argument_refusal(
            "sheet_file",
            "A hierarchical sheet cannot reference its parent file",
        ));
    }

    let parent_before = read_consistent(&parent_path)?;
    let parent = cse::Schematic::load(&parent_path)?;

    if parent.sheets.by_name(&sheet_name).is_some() {
        return Ok(argument_refusal(
            "sheet_name",
            format!(
                "Sheet named '{sheet_name}' already exists in this schematic — use edit_sheet \
                 to modify it or pick a different name"
            ),
        ));
    }

    let child_existed = child_path.is_file();
    if child_path.exists() && !child_existed {
        return Ok(argument_refusal(
            "sheet_file",
            "The child schematic path exists but is not a regular file",
        ));
    }
    let (parent_base, parent_uuid) = ensure_source_root_uuid(&parent_before)?;
    let places = match places_for_new_sheet(
        &parent_path,
        &parent_uuid,
        &parent,
        opt_str(args, "project_name"),
        "adding a sheet",
    ) {
        Ok(places) => places,
        Err(error) => return Ok(error),
    };
    let parent_base = if places[0].located.is_root {
        ensure_hierarchy_root_footer(&parent_base)?
    } else {
        parent_base
    };
    let spec = HierarchicalSheetSpec {
        name: &sheet_name,
        file: &sheet_file,
        x,
        y,
        width,
        height,
        project_name: &places[0].located.project_name,
        parent_instance_path: &places[0].path,
        page: &places[0].page,
    };
    let parent_command = SchematicCommand::insert_item(
        &parent_base,
        new_sheet_block(spec, &places),
        ItemAnchor::BeforeFooter,
        "Add hierarchical sheet",
    )?
    .requiring_unchanged_document();
    let sheet_uuid = parent_command
        .changes
        .first()
        .map(|change| change.id.to_string())
        .ok_or_else(|| anyhow::anyhow!("sheet insertion produced no item change"))?;
    let (parent_after, _) = prepare_command(&parent_path, &parent_base, &parent_command)?;

    let mut transitions = vec![FileTransition::replace(
        &parent_path,
        parent_before,
        parent_after,
    )];
    let mut patches = Vec::new();
    if child_existed {
        // The child, and every file the sheets in it place, keeps the paths
        // other sheets still give it and gains the new ones, one per placement
        // below the new sheet, since the sheets inside a file keep their own
        // paths (#126). Paths naming a deleted sheet are dropped, but only when
        // the whole hierarchy could be read to prove they are gone.
        let FilesBelow {
            found: below,
            left_out,
        } = files_below(&child_path);
        if let Some((file, why)) = left_out.first() {
            return Ok(page_allocation_conflict(
                file,
                format!(
                    "'{}' {why}, so the files below '{sheet_file}' cannot be relinked; nothing \
                     was written.",
                    file.display()
                ),
            ));
        }
        if below
            .iter()
            .any(|(file, _)| crate::tools::same_schematic_document(file, &parent_path))
        {
            return Ok(argument_refusal(
                "sheet_file",
                format!(
                    "'{sheet_file}' places '{}' through its sheets, so the new sheet would place \
                     its own parent; nothing was written.",
                    parent_path.display()
                ),
            ));
        }
        patches = link_below_new_sheet(below, &places, &sheet_uuid)?;
        transitions.extend(patches.iter().filter_map(ChildPatch::transition));
    } else {
        transitions.push(FileTransition::create(
            &child_path,
            copperpour_sexp::schematic::format_blank_schematic(),
        ));
    }
    commit_file_transaction(&dir, transitions)?;

    for patch in &patches {
        if let Some(error) = patch.verify("add_hierarchical_sheet") {
            return Ok(error);
        }
    }
    let sheet = match verify_new_sheet(&parent_path, &sheet_uuid, &places, "add_hierarchical_sheet")
    {
        Ok(sheet) => sheet,
        Err(error) => return Ok(error),
    };
    Ok(CallToolResult::json(&json!({
        "added": sheet_name,
        "sheet": sheet,
        "child_file": child_path.display().to_string(),
        "reused_existing_file": child_existed,
        "patched_symbol_instances": patches.iter().map(|patch| patch.changed).sum::<usize>()
    })))
}

/// The files `below` a new sheet, each with its hierarchy paths from that
/// sheet, keeping the paths other sheets give them and gaining the new ones in
/// every project.
fn link_below_new_sheet(
    below: Vec<(PathBuf, Vec<String>)>,
    places: &[NewSheetPlace],
    sheet_uuid: &str,
) -> anyhow::Result<Vec<ChildPatch>> {
    let mut patches = Vec::new();
    for (file, suffixes) in below {
        let before = read_consistent(&file)?;
        let mut patch = ChildPatch::new(file, before);
        for NewSheetPlace { located, path, .. } in places {
            let added = suffixes
                .iter()
                .map(|suffix| format!("{path}/{sheet_uuid}{suffix}"));
            let link = match located.live_paths_of(&patch.file) {
                Some(mut live) => {
                    live.extend(added);
                    ChildLink::Exact(live)
                }
                None => ChildLink::Added(added.collect()),
            };
            patch.link(
                &located.project_name,
                link,
                "Link hierarchical child symbols",
            )?;
        }
        patches.push(patch);
    }
    Ok(patches)
}

struct RepointedSheetRelinks {
    parent_base: String,
    patches: Vec<ChildPatch>,
}

fn plan_repointed_sheet_relinks(
    sch_path: &Path,
    before: &str,
    edited_sch: &cse::Schematic,
    sheet_uuid: &str,
    old_file: &str,
    new_file: &str,
    requested_project_name: Option<&str>,
) -> anyhow::Result<Result<RepointedSheetRelinks, CallToolResult>> {
    if !is_valid_relative_sheet_file(new_file) {
        return Ok(Err(invalid_arg(
            "new_file",
            "must be a relative .kicad_sch path without parent traversal",
        )));
    }
    let dir = parent_dir(sch_path);
    let new_child_path = dir.join(new_file);
    if !new_child_path.parent().is_some_and(Path::is_dir) {
        return Ok(Err(invalid_arg(
            "new_file",
            "the child sheet directory does not exist",
        )));
    }
    if crate::tools::same_schematic_document(&new_child_path, sch_path) {
        return Ok(Err(invalid_arg(
            "new_file",
            "a hierarchical sheet cannot reference its parent file",
        )));
    }
    if !new_child_path.exists() {
        return Ok(Err(invalid_arg(
            "new_file",
            format!("'{new_file}' does not exist; edit_sheet only repoints to an existing file"),
        )));
    }
    if !new_child_path.is_file() {
        return Ok(Err(invalid_arg(
            "new_file",
            format!("'{new_file}' is not a regular file"),
        )));
    }

    let FilesBelow {
        found: new_below,
        left_out,
    } = files_below(&new_child_path);
    if let Some((file, why)) = left_out.first() {
        return Ok(Err(page_allocation_conflict(
            file,
            format!(
                "'{}' {why}, so the files below '{new_file}' cannot be relinked; nothing was \
                 written.",
                file.display()
            ),
        )));
    }
    if new_below
        .iter()
        .any(|(file, _)| crate::tools::same_schematic_document(file, sch_path))
    {
        return Ok(Err(argument_refusal(
            "new_file",
            format!(
                "'{new_file}' places '{}' through its sheets, so the edited sheet would place its \
                 own parent; nothing was written.",
                sch_path.display()
            ),
        )));
    }

    let (parent_base, parent_uuid) = ensure_source_root_uuid(before)?;
    let parents = match locate_sheet_parents(sch_path, &parent_uuid, requested_project_name) {
        Ok(parents) => parents,
        Err(error) => return Ok(Err(error)),
    };

    struct Entry {
        file: PathBuf,
        new_suffixes: Vec<String>,
    }

    let mut entries: Vec<Entry> = Vec::new();
    for (file, _) in files_below(&dir.join(old_file)).found {
        // One that cannot join the transaction does not stop the edit.
        if crate::tools::same_schematic_document(&file, sch_path) || !joins_transaction(&dir, &file)
        {
            continue;
        }
        entries.push(Entry {
            file,
            new_suffixes: Vec::new(),
        });
    }
    for (file, suffixes) in new_below {
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| crate::tools::same_schematic_document(&entry.file, &file))
        {
            entry.new_suffixes.extend(suffixes);
        } else {
            entries.push(Entry {
                file,
                new_suffixes: suffixes,
            });
        }
    }

    let mut patches = Vec::new();
    for entry in entries {
        let is_new_target = !entry.new_suffixes.is_empty();
        let before_child = match read_consistent(&entry.file) {
            Ok(content) => content,
            Err(error) if is_new_target => return Err(error.into()),
            Err(_) => continue,
        };
        let mut patch = ChildPatch::new(entry.file, before_child);
        let wanted: Vec<_> = parents
            .iter()
            .map(|located| {
                located.live_paths_of_with_override(&patch.file, Some((sch_path, edited_sch)))
            })
            .collect();
        // A file nothing places any more keeps its records. One another project
        // still places must lose those of a project that does not.
        let still_placed = wanted.iter().flatten().any(|paths| !paths.is_empty())
            || owner_project_names(&patch.file)
                .iter()
                .any(|owner| parents.iter().all(|parent| parent.project_name != *owner));
        for (located, wanted) in parents.iter().zip(wanted) {
            let link = match wanted {
                Some(wanted) if !wanted.is_empty() => Some(ChildLink::Exact(wanted)),
                Some(_) if still_placed => patch.dropped(located).ok().flatten(),
                Some(_) => None,
                None => is_new_target.then(|| {
                    let below = |parent| {
                        entry
                            .new_suffixes
                            .iter()
                            .map(move |suffix| format!("{parent}/{sheet_uuid}{suffix}"))
                    };
                    ChildLink::Added(located.instance_paths.iter().flat_map(below).collect())
                }),
            };
            let Some(link) = link else {
                continue;
            };
            match patch.link(&located.project_name, link, "Relink edited sheet's symbols") {
                Err(error) if is_new_target => return Err(error),
                _ => {}
            }
        }
        patches.push(patch);
    }

    Ok(Ok(RepointedSheetRelinks {
        parent_base,
        patches,
    }))
}

pub(super) async fn handle_edit_sheet(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let requested_project_name = opt_str(args, "project_name");
    let requested_width = match opt_positive_f64(args, "width") {
        Ok(width) => width,
        Err(error) => return Ok(error),
    };
    let requested_height = match opt_positive_f64(args, "height") {
        Ok(height) => height,
        Err(error) => return Ok(error),
    };

    let hide_name = match opt_bool_flag(args, "hide_name") {
        Ok(hide) => hide,
        Err(error) => return Ok(error),
    };
    let hide_file = match opt_bool_flag(args, "hide_file") {
        Ok(hide) => hide,
        Err(error) => return Ok(error),
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();
    let old_file = sheet.file().to_string();

    // `requested` is what the caller asked to set, `changed` is what actually
    // differs. They diverge when a caller re-asserts the state that is already
    // there, which is a request the sheet can honor.
    let mut requested = Vec::new();
    let mut changed = Vec::new();
    if let Some(new_name) = opt_str(args, "new_name") {
        requested.push("name");
        if sheet.name() != new_name {
            sheet.set_name(new_name);
            changed.push("name");
        }
    }
    let mut repointed_file = None;
    if let Some(new_file) = opt_str(args, "new_file") {
        requested.push("file");
        if sheet.file() != new_file {
            sheet.set_file(new_file);
            changed.push("file");
            repointed_file = Some(new_file.to_string());
        }
    }
    if let (Some(x), Some(y)) = (opt_f64(args, "x"), opt_f64(args, "y")) {
        requested.push("position");
        if sheet.at.x != x || sheet.at.y != y {
            sheet.move_to(x, y);
            changed.push("position");
        }
    }
    if let (Some(w), Some(h)) = (requested_width, requested_height) {
        requested.push("size");
        if sheet.width != w || sheet.height != h {
            sheet.set_size(w, h);
            changed.push("size");
        }
    }
    for (hide, field, label) in [
        (hide_name, "Sheetname", "hide_name"),
        (hide_file, "Sheetfile", "hide_file"),
    ] {
        let Some(hide) = hide else { continue };
        requested.push(label);
        match sheet.set_property_hidden(field, hide) {
            Some(true) => changed.push(label),
            Some(false) => {}
            None => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile {
                        path: sch_path.display().to_string(),
                        reason: format!("sheet '{sheet_name}' has no {field} property"),
                    },
                    format!("Sheet '{sheet_name}' has no {field} field"),
                ));
            }
        }
    }

    if requested.is_empty() {
        return Ok(argument_refusal(
            "fields",
            "No fields to change — provide at least one of: new_name, new_file, hide_name, \
             hide_file, x+y, width+height",
        ));
    }

    let project_name = match resolve_edit_sheet_project_name(&sch_path, requested_project_name) {
        Ok(name) => name,
        Err(error) => return Ok(error),
    };
    let RepointedSheetRelinks {
        parent_base,
        patches,
    } = match repointed_file.as_deref() {
        Some(new_file) => match plan_repointed_sheet_relinks(
            &sch_path,
            &before,
            &sch,
            &sheet_uuid,
            &old_file,
            new_file,
            requested_project_name,
        )? {
            Ok(relinks) => relinks,
            Err(error) => return Ok(error),
        },
        None => RepointedSheetRelinks {
            parent_base: before.clone(),
            patches: Vec::new(),
        },
    };

    let summary = {
        let sheet = sch
            .sheets
            .by_uuid(&sheet_uuid)
            .ok_or_else(|| anyhow::anyhow!("edited sheet UUID {sheet_uuid} missing"))?;
        sheet_json(sheet, &project_name)
    };
    // Skip the commit outright when nothing differs. Writing would reserialise
    // the whole sheet (#210) and produce a diff for a request that asked for
    // the state already on disk.
    if !changed.is_empty() {
        if let Some(error) = commit_edited_sheet_item_with_children(
            &sch_path,
            &before,
            &parent_base,
            &sch,
            &sheet_uuid,
            "edit_sheet",
            patches.iter().filter_map(ChildPatch::transition).collect(),
        )? {
            return Ok(error);
        }
        for patch in &patches {
            if let Some(error) = patch.verify("edit_sheet") {
                return Ok(error);
            }
        }
    }
    Ok(CallToolResult::json(&json!({
        "edited": sheet_name,
        "changed": !changed.is_empty(),
        "changed_fields": changed,
        "requested_fields": requested,
        "sheet": summary,
        "relinked_symbol_instances": patches.iter().map(|patch| patch.changed).sum::<usize>()
    })))
}

pub(super) async fn handle_move_sheet(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    match sch.sheets.by_name_mut(&sheet_name) {
        Some(sheet) => {
            let sheet_uuid = sheet.uuid.clone();
            let changed = sheet.at.x != x || sheet.at.y != y;
            if changed {
                sheet.move_to(x, y);
                if let Some(error) =
                    commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "move_sheet")?
                {
                    return Ok(error);
                }
            }
            Ok(CallToolResult::json(
                &json!({ "moved": sheet_name, "x": x, "y": y, "changed": changed }),
            ))
        }
        None => Ok(sheet_not_found("sheet_name", &sheet_name)),
    }
}

pub(super) async fn handle_delete_sheet(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let sch = cse::Schematic::load(&sch_path)?;
    match sch.sheets.by_name(&sheet_name) {
        Some(removed) => {
            let child_file = removed.file().to_owned();
            let uuid = removed.uuid.clone();
            let command =
                SchematicCommand::delete_item(&before, ItemId::new(uuid.clone())?, "Delete sheet")?;
            let intent = SheetMutationIntent::Absent { uuid: uuid.clone() };
            let child_path = parent_dir(&sch_path).join(&child_file);
            let unlinks = match sch.uuid.as_deref() {
                Some(parent_uuid) => {
                    match remaining_child_links(&sch_path, parent_uuid, &child_path, &uuid) {
                        Ok(unlinks) => unlinks,
                        Err(error) => return Ok(error),
                    }
                }
                None => Vec::new(),
            };
            if let Some(error) = commit_verified_sheet_mutation(
                &sch_path,
                &before,
                &command,
                &intent,
                "delete_sheet",
                unlinks.iter().filter_map(ChildPatch::transition).collect(),
            )? {
                return Ok(error);
            }
            for unlink in &unlinks {
                if let Some(error) = unlink.verify("delete_sheet") {
                    return Ok(error);
                }
            }
            Ok(CallToolResult::json(&json!({
                "deleted": sheet_name,
                "child_file_preserved": child_file,
                "unlinked_symbol_instances": unlinks.iter().map(|unlink| unlink.changed).sum::<usize>(),
                "note": "The child schematic file was not deleted. Remaining sheets' page \
                         numbers may now have a gap — call renumber_sheet_pages if needed."
            })))
        }
        None => Ok(sheet_not_found("sheet_name", &sheet_name)),
    }
}

pub(super) async fn handle_duplicate_sheet(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let source_name = match require_str(args, "source_sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let new_name = match require_str(args, "new_sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let new_file = match require_str(args, "new_file") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let parent_before = read_consistent(&sch_path)?;
    let parent = cse::Schematic::load(&sch_path)?;

    if parent.sheets.by_name(&new_name).is_some() {
        return Ok(argument_refusal(
            "new_sheet_name",
            format!("Sheet named '{new_name}' already exists"),
        ));
    }

    let (src_x, src_y, src_w, src_h, src_file) = match parent.sheets.by_name(&source_name) {
        Some(s) => {
            let (x, y) = s.position();
            (x, y, s.width, s.height, s.file().to_string())
        }
        None => return Ok(sheet_not_found("source_sheet_name", &source_name)),
    };

    let dir = parent_dir(&sch_path);
    let source_child = dir.join(&src_file);
    let new_child = dir.join(&new_file);

    if !is_valid_relative_sheet_file(&new_file) || !new_child.parent().is_some_and(Path::is_dir) {
        return Ok(argument_refusal(
            "new_file",
            "new_file must be a relative .kicad_sch path in an existing project directory",
        ));
    }

    if new_child.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![new_child.display().to_string()],
            },
            format!(
                "'{new_file}' already exists — pick a different file name, or use \
                 add_hierarchical_sheet to link the existing file instead of duplicating"
            ),
        ));
    }
    if !source_child.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&source_child),
            format!("Source sheet's file '{src_file}' was not found on disk — cannot duplicate"),
        ));
    }

    const DUPLICATE_OFFSET_MM: f64 = 20.0;
    let (parent_base, parent_uuid) = ensure_source_root_uuid(&parent_before)?;
    let places = match places_for_new_sheet(
        &sch_path,
        &parent_uuid,
        &parent,
        opt_str(args, "project_name"),
        "duplicating a sheet",
    ) {
        Ok(places) => places,
        Err(error) => return Ok(error),
    };
    let parent_base = if places[0].located.is_root {
        ensure_hierarchy_root_footer(&parent_base)?
    } else {
        parent_base
    };
    let spec = HierarchicalSheetSpec {
        name: &new_name,
        file: &new_file,
        x: src_x + DUPLICATE_OFFSET_MM,
        y: src_y + DUPLICATE_OFFSET_MM,
        width: src_w,
        height: src_h,
        project_name: &places[0].located.project_name,
        parent_instance_path: &places[0].path,
        page: &places[0].page,
    };
    let parent_command = SchematicCommand::insert_item(
        &parent_base,
        new_sheet_block(spec, &places),
        ItemAnchor::BeforeFooter,
        "Duplicate hierarchical sheet",
    )?
    .requiring_unchanged_document();
    let sheet_uuid = parent_command
        .changes
        .first()
        .map(|change| change.id.to_string())
        .ok_or_else(|| anyhow::anyhow!("sheet duplication produced no item change"))?;
    let (parent_after, _) = prepare_command(&sch_path, &parent_base, &parent_command)?;

    let source_child_content = read_consistent(&source_child)?;
    // Fresh identities for the copy's own items before the root is renamed;
    // otherwise the duplicate shares every nested UUID with its source.
    let refreshed_child = regenerate_item_uuids(&source_child_content);
    let duplicated_uuid = uuid::Uuid::new_v4().to_string();
    let duplicated_base = replace_source_root_uuid(&refreshed_child, &duplicated_uuid)?;
    let mut patch = ChildPatch::new(new_child.clone(), duplicated_base);
    for place in &places {
        // The copy is placed once, so it drops the source's paths in this project.
        patch.link(
            &place.located.project_name,
            ChildLink::Exact(vec![format!("{}/{sheet_uuid}", place.path)]),
            "Link duplicated child symbols",
        )?;
    }
    // The sheets in the copy place the source's files once more. One that
    // cannot be read or join the transaction does not stop the duplicate.
    let copy = cse::Schematic::from_source(&new_child, &patch.after)?;
    let mut below: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for sheet in copy.sheets.iter() {
        for (file, suffixes) in files_below(&parent_dir(&new_child).join(sheet.file())).found {
            if !joins_transaction(&dir, &file) {
                continue;
            }
            let suffixes = suffixes.iter().map(|s| format!("/{}{s}", sheet.uuid));
            match below
                .iter_mut()
                .find(|(known, _)| crate::tools::same_schematic_document(known, &file))
            {
                Some((_, known)) => known.extend(suffixes),
                None => below.push((file, suffixes.collect())),
            }
        }
    }
    let mut patches = link_below_new_sheet(below, &places, &sheet_uuid)?;
    let mut transitions = vec![
        FileTransition::replace(&sch_path, parent_before, parent_after),
        FileTransition::create(&new_child, patch.after.clone()),
    ];
    transitions.extend(patches.iter().filter_map(ChildPatch::transition));
    commit_file_transaction(&dir, transitions)?;
    patches.push(patch);
    for patch in &patches {
        if let Some(error) = patch.verify("duplicate_sheet") {
            return Ok(error);
        }
    }

    let sheet = match verify_new_sheet(&sch_path, &sheet_uuid, &places, "duplicate_sheet") {
        Ok(sheet) => sheet,
        Err(error) => return Ok(error),
    };
    Ok(CallToolResult::json(&json!({
        "duplicated_from": source_name,
        "sheet": sheet,
        "child_file": new_child.display().to_string(),
        "patched_symbol_instances": patches.iter().map(|patch| patch.changed).sum::<usize>()
    })))
}
