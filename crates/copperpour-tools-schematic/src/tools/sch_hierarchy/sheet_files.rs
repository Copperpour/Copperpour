//! Shared sheet-file machinery for the `sch_hierarchy` toolset: parent/child
//! sheet file links, project-wide page allocation, UUID regeneration, and the
//! verified read-back commit every sheet mutation goes through.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{SchematicOwnership, TopLevelSheet, invalid_arg, project_name_for};
use copperpour_schematic_editor as cse;
use copperpour_sexp::schematic::{HierarchicalSheetSpec, format_shared_hierarchical_sheet};
use copperpour_sexp::{
    FileTransition, ItemId, SchematicCommand, SexpError, TransactionFailure, commit_command,
    parse_sexp, prepare_command, read_consistent, try_commit_file_transaction,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub(crate) use crate::tools::MAX_HIERARCHY_DEPTH;
pub(super) fn parent_dir(sch_path: &Path) -> PathBuf {
    copperpour_sexp::writer::parent_directory(sch_path).to_path_buf()
}

#[cfg(test)]
pub(super) fn create_blank_schematic(path: &Path) -> anyhow::Result<()> {
    let template = crate::tools::blank_schematic_template();
    copperpour_sexp::writer::write_new_atomic(path, &template)?;
    // Round-trip through cse so the file is normalised to its writer's format,
    // matching the existing `create_schematic` tool's behavior.
    let sch = cse::Schematic::load(path)?;
    sch.overwrite()?;
    Ok(())
}

fn record_root_sheet_instance_page(sch: &cse::Schematic, used: &mut HashSet<u32>) {
    for node in &sch.raw_other {
        if node.tag() != Some("sheet_instances") {
            continue;
        }
        for path in node.find_all("path") {
            if path.value() != Some("/") {
                continue;
            }
            if let Some(n) = path
                .get_value("page")
                .and_then(|p| p.trim().parse::<u32>().ok())
                && n > 0
            {
                used.insert(n);
            }
        }
    }
}

fn record_sheet_pages(
    sheet: &cse::Sheet,
    project_name: &str,
    hier_prefix: &str,
    is_root: bool,
    used: &mut HashSet<u32>,
) {
    let page = sheet
        .page_at(project_name, hier_prefix)
        .or_else(|| {
            // eeschema matches a sheet's page by parent instance path alone
            // (and older files may store an empty project name or "/").
            sheet
                .instances
                .iter()
                .find(|inst| inst.path == hier_prefix)
                .map(|inst| inst.page.as_str())
        })
        .or_else(|| sheet.page(project_name))
        .or_else(|| {
            is_root
                .then(|| {
                    sheet
                        .instances
                        .iter()
                        .find(|inst| inst.project_name.is_empty() && inst.path == "/")
                        .map(|inst| inst.page.as_str())
                })
                .flatten()
        });
    if let Some(n) = page.and_then(|p| p.trim().parse::<u32>().ok())
        && n > 0
    {
        used.insert(n);
    }
}

/// An `invalid_argument` refusal on `field` whose message is the reason, so
/// the text callers already read is unchanged.
pub(super) fn argument_refusal(field: &str, message: impl Into<String>) -> CallToolResult {
    let message = message.into();
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: message.clone(),
        },
        message,
    )
}

/// The schematic holds no sheet named `name`.
pub(super) fn sheet_not_found(field: &str, name: &str) -> CallToolResult {
    argument_refusal(field, format!("Sheet '{name}' not found"))
}

/// A hierarchy the page walk or relink walk cannot finish (a cycle, or a sheet
/// it cannot read) is a `conflict` on that file: nothing was written.
pub(super) fn page_allocation_conflict(path: &Path, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![path.display().to_string()],
        },
        message,
    )
}

fn collect_used_pages(
    path: &Path,
    hier_prefix: &str,
    project_name: &str,
    parent_override: (&Path, &cse::Schematic),
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    used: &mut HashSet<u32>,
) -> Result<(), CallToolResult> {
    if depth > MAX_HIERARCHY_DEPTH {
        return Err(page_allocation_conflict(
            path,
            format!(
                "Schematic hierarchy exceeds maximum depth ({MAX_HIERARCHY_DEPTH}) at '{}' — \
                 possible reference cycle; nothing was written",
                path.display()
            ),
        ));
    }
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon.clone()) {
        return Err(page_allocation_conflict(
            path,
            format!(
                "Schematic hierarchy contains a cycle through '{}'; nothing was written",
                path.display()
            ),
        ));
    }

    let loaded;
    let sch = if crate::tools::same_schematic_document(path, parent_override.0) {
        parent_override.1
    } else {
        loaded = match cse::Schematic::load(path) {
            Ok(sch) => sch,
            Err(_) if depth > 0 => {
                // An unreadable descendant cannot be walked, but its own sheet
                // block in its parent was already recorded. Nested targets have
                // already been refused by `resolve_schematic_owners`.
                visited.remove(&canon);
                return Ok(());
            }
            Err(error) => {
                visited.remove(&canon);
                return Err(page_allocation_conflict(
                    path,
                    format!(
                        "Cannot read '{}' while allocating a sheet page number: {error}; \
                         nothing was written",
                        path.display()
                    ),
                ));
            }
        };
        &loaded
    };

    if depth == 0 {
        record_root_sheet_instance_page(sch, used);
    }
    let dir = parent_dir(path);
    for sheet in sch.sheets.iter() {
        record_sheet_pages(sheet, project_name, hier_prefix, depth == 0, used);
        if sheet.file().is_empty() {
            continue;
        }
        let child_path = dir.join(sheet.file());
        if child_path.is_file() {
            let child_prefix = format!("{hier_prefix}/{}", sheet.uuid);
            if let Err(error) = collect_used_pages(
                &child_path,
                &child_prefix,
                project_name,
                parent_override,
                depth + 1,
                visited,
                used,
            ) {
                visited.remove(&canon);
                return Err(error);
            }
        }
    }
    visited.remove(&canon);
    Ok(())
}

/// Allocate the lowest positive page number >= 2 not already used by any sheet
/// placement in the owning project's hierarchy (page 1 is reserved for the root).
pub(super) fn next_free_page(
    located: &SheetParent,
    parent_path: &Path,
    parent: &cse::Schematic,
    project_name: &str,
) -> Result<u32, CallToolResult> {
    let Some(top_level_sheets) = located.top_level_sheets.as_deref() else {
        return Err(page_allocation_conflict(
            parent_path,
            "Cannot determine free page numbers because another top-level sheet in this project \
             could not be read; nothing was written"
                .to_string(),
        ));
    };
    let mut used = HashSet::new();
    let mut visited = HashSet::new();
    for top_level in top_level_sheets {
        let root_prefix = format!("/{}", top_level.uuid);
        collect_used_pages(
            &top_level.schematic,
            &root_prefix,
            project_name,
            (parent_path, parent),
            0,
            &mut visited,
            &mut used,
        )?;
    }
    (2u32..).find(|page| !used.contains(page)).ok_or_else(|| {
        page_allocation_conflict(
            parent_path,
            "No free page numbers remain in this schematic hierarchy".to_string(),
        )
    })
}

/// Read the committed parent back and verify the newly inserted sheet records
/// `expected_page` at `parent_instance_path`. Returns `mutation_outcome_uncertain`
/// if the committed file does not hold it.
pub(super) fn verify_committed_sheet(
    parent_path: &Path,
    sheet_uuid: &str,
    project_name: &str,
    parent_instance_path: &str,
    expected_page: &str,
    operation: &str,
) -> Result<Value, CallToolResult> {
    let committed = cse::Schematic::load(parent_path).map_err(|error| {
        crate::tools::mutation_outcome_uncertain(
            parent_path,
            operation,
            format!("the parent schematic could not be read back: {error}"),
        )
    })?;
    let Some(sheet_ref) = committed.sheets.by_uuid(sheet_uuid) else {
        return Err(crate::tools::mutation_outcome_uncertain(
            parent_path,
            operation,
            format!("the committed sheet '{sheet_uuid}' was not found on readback"),
        ));
    };
    let observed_page = sheet_ref.page_at(project_name, parent_instance_path);
    if observed_page != Some(expected_page) {
        return Err(crate::tools::mutation_outcome_uncertain(
            parent_path,
            operation,
            format!(
                "the committed sheet recorded page {observed_page:?} at '{parent_instance_path}' \
                 for project '{project_name}', expected '{expected_page}'"
            ),
        ));
    }
    Ok(sheet_json(sheet_ref, project_name))
}

pub(super) fn sheet_json(sheet: &cse::Sheet, project_name: &str) -> Value {
    let (x, y) = sheet.position();
    json!({
        "name": sheet.name(),
        "file": sheet.file(),
        "uuid": sheet.uuid,
        "x": x,
        "y": y,
        "width": sheet.width,
        "height": sheet.height,
        "page": sheet.page(project_name),
        "hide_name": sheet.property_hidden("Sheetname"),
        "hide_file": sheet.property_hidden("Sheetfile"),
        "pins": sheet.pins.iter().map(|p| {
            let (px, py) = p.position();
            json!({ "name": p.name, "pin_type": p.pin_type, "x": px, "y": py })
        }).collect::<Vec<_>>()
    })
}

pub(super) fn ensure_source_root_uuid(source: &str) -> anyhow::Result<(String, String)> {
    let tree = parse_sexp(source)?;
    if let Some(uuid) = tree.find_str("uuid") {
        return Ok((source.to_owned(), uuid.to_owned()));
    }
    let uuid = copperpour_sexp::writer::new_uuid();
    let children = copperpour_sexp::writer::find_direct_child_blocks(source, "kicad_sch");
    let anchor = children
        .iter()
        .find_map(|(start, end)| {
            let node = parse_sexp(&source[*start..*end]).ok()?;
            (!matches!(
                node.head(),
                Some("version" | "generator" | "generator_version")
            ))
            .then_some(*start)
        })
        .ok_or_else(|| anyhow::anyhow!("parent schematic has no UUID insertion anchor"))?;
    let line_start = source[..anchor]
        .rfind('\n')
        .map_or(anchor, |newline| newline + 1);
    let indent = &source[line_start..anchor];
    if !indent.chars().all(char::is_whitespace) {
        anyhow::bail!("parent schematic metadata is not line-oriented");
    }
    let replacement =
        copperpour_sexp::writer::as_written_into(&format!("{indent}(uuid \"{uuid}\")\n"), source);
    let updated = copperpour_sexp::writer::apply_edits(
        source.to_owned(),
        vec![copperpour_sexp::writer::SexpEdit::insert(
            line_start,
            replacement,
        )],
    );
    Ok((updated, uuid))
}

/// Ensure the root schematic carries the canonical hierarchy footer KiCad
/// writes for a page-one root.  Without these records Eeschema repairs the
/// file on open, even when every hierarchical sheet block is otherwise valid.
pub(super) fn ensure_hierarchy_root_footer(source: &str) -> anyhow::Result<String> {
    fn direct_child(source: &str, wanted: &str) -> Option<(usize, usize)> {
        copperpour_sexp::writer::find_direct_child_blocks(source, "kicad_sch")
            .into_iter()
            .find(|(start, end)| {
                parse_sexp(&source[*start..*end])
                    .ok()
                    .and_then(|node| node.head().map(str::to_owned))
                    .as_deref()
                    == Some(wanted)
            })
    }

    fn line_start(source: &str, offset: usize) -> usize {
        source[..offset]
            .rfind('\n')
            .map_or(offset, |newline| newline + 1)
    }

    fn root_close_line(source: &str) -> anyhow::Result<usize> {
        let root_start = copperpour_sexp::writer::find_block_starts(source, "kicad_sch")
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("schematic has no kicad_sch root"))?;
        let (_, root_end) = copperpour_sexp::writer::find_balanced_block(source, root_start)
            .ok_or_else(|| anyhow::anyhow!("schematic root is not balanced"))?;
        Ok(line_start(source, root_end - 1))
    }

    let mut updated = source.to_owned();
    if direct_child(&updated, "sheet_instances").is_none() {
        let anchor = direct_child(&updated, "embedded_fonts")
            .map(|(start, _)| line_start(&updated, start))
            .map(Ok)
            .unwrap_or_else(|| root_close_line(&updated))?;
        let footer = copperpour_sexp::writer::as_written_into(
            "\t(sheet_instances\n\t\t(path \"/\"\n\t\t\t(page \"1\")\n\t\t)\n\t)\n",
            &updated,
        );
        updated.insert_str(anchor, &footer);
    }
    if direct_child(&updated, "embedded_fonts").is_none() {
        let anchor = root_close_line(&updated)?;
        let footer = copperpour_sexp::writer::as_written_into("\t(embedded_fonts no)\n", &updated);
        updated.insert_str(anchor, &footer);
    }
    Ok(updated)
}

/// Give every item in a duplicated document its own UUID.
///
/// `duplicate_sheet` rewrote only the root `(uuid ...)`. Every nested item —
/// text, symbols, wires, labels, sheet pins — arrived in the copy still
/// carrying the source's UUID, so two sheets claimed the same identities and
/// anything resolving by UUID picks one of them arbitrarily.
///
/// Replacements are applied per quoted string rather than by substring, and a
/// string is remapped segment by segment, so an instance `(path "/a/b")` that
/// names a renamed item follows it instead of dangling. Matching whole segments
/// also keeps short non-UUID identifiers, which fixtures and project names use,
/// from being rewritten where they merely occur inside another word.
pub(super) fn regenerate_item_uuids(source: &str) -> String {
    const DECLARATION: &str = "(uuid \"";

    let mut mapping: HashMap<&str, String> = HashMap::new();
    let mut rest = source;
    while let Some(at) = rest.find(DECLARATION) {
        let body = &rest[at + DECLARATION.len()..];
        let Some(end) = body.find('"') else { break };
        let declared = &body[..end];
        if !declared.is_empty() {
            mapping
                .entry(declared)
                .or_insert_with(|| uuid::Uuid::new_v4().to_string());
        }
        rest = &body[end..];
    }
    if mapping.is_empty() {
        return source.to_owned();
    }

    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('"') {
        out.push_str(&rest[..=at]);
        let body = &rest[at + 1..];
        let mut end = None;
        let mut escaped = false;
        for (index, ch) in body.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => {
                    end = Some(index);
                    break;
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            rest = body;
            break;
        };
        out.push_str(&remap_uuid_string(&body[..end], &mapping));
        out.push('"');
        rest = &body[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Remap a quoted string: either the whole value, or each `/`-separated segment
/// of an instance path.
fn remap_uuid_string(value: &str, mapping: &HashMap<&str, String>) -> String {
    if let Some(replacement) = mapping.get(value) {
        return replacement.clone();
    }
    if !value.contains('/') {
        return value.to_owned();
    }
    value
        .split('/')
        .map(|segment| {
            mapping
                .get(segment)
                .map_or(segment, |replacement| replacement.as_str())
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn replace_source_root_uuid(source: &str, uuid: &str) -> anyhow::Result<String> {
    let children = copperpour_sexp::writer::find_direct_child_blocks(source, "kicad_sch");
    let range = children.iter().find_map(|(start, end)| {
        parse_sexp(&source[*start..*end])
            .ok()
            .is_some_and(|node| node.head() == Some("uuid"))
            .then_some((*start, *end))
    });
    if let Some((start, end)) = range {
        return Ok(copperpour_sexp::writer::apply_edits(
            source.to_owned(),
            vec![copperpour_sexp::writer::SexpEdit::replace(
                start,
                end,
                format!("(uuid \"{uuid}\")"),
            )],
        ));
    }
    let (with_uuid, generated) = ensure_source_root_uuid(source)?;
    replace_source_root_uuid(&with_uuid, uuid)
        .or_else(|_| anyhow::bail!("could not replace newly inserted schematic UUID {generated}"))
}

#[derive(Debug)]
pub(super) enum SheetMutationIntent {
    Present {
        uuid: String,
        expected: cse::sexp::SexpNode,
    },
    Absent {
        uuid: String,
    },
}

fn verify_sheet_mutation(
    schematic: &cse::Schematic,
    intent: &SheetMutationIntent,
    phase: &str,
) -> Result<(), String> {
    let uuid = match intent {
        SheetMutationIntent::Present { uuid, .. } | SheetMutationIntent::Absent { uuid } => uuid,
    };
    let matching: Vec<_> = schematic
        .sheets
        .iter()
        .filter(|sheet| sheet.uuid == *uuid)
        .collect();
    match intent {
        SheetMutationIntent::Present { expected, .. } => {
            if matching.len() != 1 {
                return Err(format!(
                    "{phase} result contains {} sheet items with UUID {uuid}; expected exactly one",
                    matching.len()
                ));
            }
            if &matching[0].to_sexp() != expected {
                return Err(format!(
                    "{phase} sheet UUID {uuid} differs from the edited intent"
                ));
            }
        }
        SheetMutationIntent::Absent { .. } if !matching.is_empty() => {
            return Err(format!(
                "{phase} result still contains {} sheet items with deleted UUID {uuid}",
                matching.len()
            ));
        }
        SheetMutationIntent::Absent { .. } => {}
    }
    Ok(())
}

fn sheet_precommit_refusal(path: &Path, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: path.display().to_string(),
            reason: reason.clone(),
        },
        format!("Prospective hierarchy validation failed; nothing was written. {reason}"),
    )
}

#[cfg(test)]
pub(super) enum HierarchyProspectiveFault {
    Replace { from: String, to: String },
    RestoreDeletedSheet(String),
}

#[cfg(test)]
thread_local! {
    /// One-shot corruption of a prospective hierarchy result. Tests use it to
    /// reproduce the wrong-bytes writer failure through a real handler.
    pub(super) static HIERARCHY_PROSPECTIVE_FAULT: std::cell::RefCell<Option<HierarchyProspectiveFault>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn apply_hierarchy_prospective_fault(source: String) -> String {
    HIERARCHY_PROSPECTIVE_FAULT.with(|fault| {
        let Some(fault) = fault.borrow_mut().take() else {
            return source;
        };
        match fault {
            HierarchyProspectiveFault::Replace { from, to } => {
                assert!(
                    source.contains(&from),
                    "prospective hierarchy fault anchor was not present: {from}"
                );
                source.replacen(&from, &to, 1)
            }
            HierarchyProspectiveFault::RestoreDeletedSheet(sheet) => {
                let closing = source
                    .rfind("\n)")
                    .expect("prospective schematic has a root closing line");
                let mut corrupted = source;
                corrupted.insert_str(closing, &format!("\n{sheet}"));
                corrupted
            }
        }
    })
}

/// Commit `command`, together with the `children` transitions, after
/// validating the exact prospective text, then independently verify the saved
/// document.
pub(super) fn commit_verified_sheet_mutation(
    path: &Path,
    before: &str,
    command: &SchematicCommand,
    intent: &SheetMutationIntent,
    operation: &str,
    children: Vec<FileTransition>,
) -> anyhow::Result<Option<CallToolResult>> {
    commit_verified_sheet_mutation_from_base(
        path, before, before, command, intent, operation, children,
    )
}

/// A failed sheet transaction. A failure that leaves its journal behind may
/// already have replaced some targets, so it is reported as
/// `mutation_outcome_uncertain` with the journal to inspect. A readback
/// mismatch, and a failure with no journal, which changed nothing, propagate
/// as errors for dispatch to classify.
fn transaction_failure_result(
    failure: TransactionFailure,
    operation: &str,
) -> Result<CallToolResult, SexpError> {
    match failure.journal {
        Some(journal) if !matches!(failure.error, SexpError::ReadbackMismatch { .. }) => {
            let directory = journal.parent().unwrap_or(Path::new("."));
            Ok(CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: operation.to_owned(),
                    path: journal.display().to_string(),
                    reason: failure.error.to_string(),
                },
                format!(
                    "{operation} persistence is uncertain: journal {} may remain, so files may \
                     already have been written. Run `copperpour transaction status {}` on the \
                     journal's directory before retrying. {}",
                    journal.display(),
                    directory.display(),
                    failure.error,
                ),
            ))
        }
        _ => Err(failure.error),
    }
}

pub(super) fn commit_verified_sheet_mutation_from_base(
    path: &Path,
    before: &str,
    base: &str,
    command: &SchematicCommand,
    intent: &SheetMutationIntent,
    operation: &str,
    children: Vec<FileTransition>,
) -> anyhow::Result<Option<CallToolResult>> {
    let (prepared, _) = prepare_command(path, base, command)?;
    let prospective_source = prepared.clone();
    #[cfg(test)]
    let prospective_source = apply_hierarchy_prospective_fault(prospective_source);
    let prospective = match cse::Schematic::from_source(path, prospective_source) {
        Ok(schematic) => schematic,
        Err(error) => {
            return Ok(Some(sheet_precommit_refusal(
                path,
                format!("prospective schematic is not readable: {error}"),
            )));
        }
    };
    if let Err(reason) = verify_sheet_mutation(&prospective, intent, "prospective") {
        return Ok(Some(sheet_precommit_refusal(path, reason)));
    }

    if children.is_empty() && base == before {
        commit_command(path, command)?;
    } else {
        let mut transitions = vec![FileTransition::replace(path, before.to_owned(), prepared)];
        transitions.extend(children);
        if let Err(failure) = try_commit_file_transaction(parent_dir(path), transitions) {
            return Ok(Some(transaction_failure_result(failure, operation)?));
        }
    }
    let committed = match cse::Schematic::load(path) {
        Ok(schematic) => schematic,
        Err(error) => {
            return Ok(Some(crate::tools::mutation_outcome_uncertain(
                path,
                operation,
                format!("The committed schematic could not be loaded: {error}"),
            )));
        }
    };
    if let Err(reason) = verify_sheet_mutation(&committed, intent, "post-commit") {
        return Ok(Some(crate::tools::mutation_outcome_uncertain(
            path, operation, reason,
        )));
    }
    Ok(None)
}

/// Commit one edited sheet item after validating the exact prospective text,
/// then independently verify the saved document.
pub(super) fn commit_edited_sheet_item(
    path: &Path,
    before: &str,
    edited: &cse::Schematic,
    uuid: &str,
    label: &str,
) -> anyhow::Result<Option<CallToolResult>> {
    commit_edited_sheet_item_with_children(path, before, before, edited, uuid, label, Vec::new())
}

pub(super) fn commit_edited_sheet_item_with_children(
    path: &Path,
    before: &str,
    base: &str,
    edited: &cse::Schematic,
    uuid: &str,
    label: &str,
    children: Vec<FileTransition>,
) -> anyhow::Result<Option<CallToolResult>> {
    let command = SchematicCommand::replace_item_from_document(
        base,
        &edited.to_source(),
        ItemId::new(uuid)?,
        label,
    )?;
    let intended = edited
        .sheets
        .by_uuid(uuid)
        .ok_or_else(|| anyhow::anyhow!("edited {label} result has no sheet UUID {uuid}"))?;
    let intent = SheetMutationIntent::Present {
        uuid: uuid.to_owned(),
        expected: intended.to_sexp(),
    };
    commit_verified_sheet_mutation_from_base(path, before, base, &command, &intent, label, children)
}

/// Where a sheet added to, or deleted from, a parent file sits in its project.
pub(super) struct SheetParent {
    pub(super) project_name: String,
    /// The project's top-level sheets, or `None` when one cannot be read.
    pub(super) top_level_sheets: Option<Vec<TopLevelSheet>>,
    /// The parent's hierarchy paths, which the sheets inside it key to.
    pub(super) instance_paths: Vec<String>,
    /// Whether the parent is the root, which alone carries `sheet_instances`.
    pub(super) is_root: bool,
}

impl SheetParent {
    /// The one path a new sheet keys to. A parent placed more than once would
    /// need a page and an instance per placement, which nothing writes yet.
    pub(super) fn single_instance_path(
        &self,
        parent_path: &Path,
        operation: &str,
    ) -> Result<String, CallToolResult> {
        match self.instance_paths.as_slice() {
            [path] => Ok(path.clone()),
            paths => Err(invalid_arg(
                "schematic",
                format!(
                    "'{}' is placed {} times in its hierarchy; {operation} on a reused \
                     sheet is not supported",
                    parent_path.display(),
                    paths.len()
                ),
            )),
        }
    }

    /// Every hierarchy path at which a top-level sheet instantiates `file`, or
    /// `None` when a sheet on the way cannot be read.
    pub(super) fn live_paths_of(&self, file: &Path) -> Option<Vec<String>> {
        self.live_paths_of_with_override(file, None)
    }

    pub(super) fn live_paths_of_with_override(
        &self,
        file: &Path,
        override_schematic: Option<(&Path, &cse::Schematic)>,
    ) -> Option<Vec<String>> {
        crate::tools::top_level_instance_paths(
            self.top_level_sheets.as_deref()?,
            file,
            override_schematic,
        )
    }
}

pub(super) fn is_valid_relative_sheet_file(file: &str) -> bool {
    let relative = Path::new(file);
    !relative.is_absolute()
        && relative
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
        && relative
            .extension()
            .is_some_and(|extension| extension == "kicad_sch")
}

/// Refuse a `project_name` that is none of the `owners` of `parent_path`.
fn check_project_name(
    parent_path: &Path,
    owners: &[String],
    requested: Option<&str>,
) -> Result<(), CallToolResult> {
    if requested.is_some_and(|name| owners.iter().all(|owner| owner != name)) {
        return Err(invalid_arg(
            "project_name",
            format!(
                "'{}' belongs to project '{}'; omit project_name or pass that name",
                parent_path.display(),
                owners.join("' and '")
            ),
        ));
    }
    Ok(())
}

/// The names of the projects that place `path`, when determinable without
/// failing on an incomplete hierarchy.
pub(super) fn owner_project_names(path: &Path) -> Vec<String> {
    let project_file = path.with_extension("kicad_pro");
    if project_file.is_file()
        && crate::tools::listed_top_level_sheets(&project_file)
            .iter()
            .any(|(sheet, _)| crate::tools::same_schematic_document(sheet, path))
    {
        return vec![project_name_for(path)];
    }
    crate::tools::resolve_schematic_owners(path)
        .unwrap_or_default()
        .iter()
        .map(SchematicOwnership::project_name)
        .collect()
}

/// Resolve the project name for `edit_sheet` when `Sheetfile` does not change.
/// When `path` has a proven owning project, a disagreeing `project_name` is
/// refused; when ownership cannot be proven, falls back to the caller's value
/// or `path`'s stem so edits that do not relink still succeed on broken trees.
pub(super) fn resolve_edit_sheet_project_name(
    path: &Path,
    requested: Option<&str>,
) -> Result<String, CallToolResult> {
    let owners = owner_project_names(path);
    if !owners.is_empty() {
        check_project_name(path, &owners, requested)?;
    }
    Ok(requested
        .map(str::to_owned)
        .or_else(|| owners.into_iter().next())
        .unwrap_or_else(|| project_name_for(path)))
}

/// Place `parent_path` in its project, as `validate_sheet_instance_state`
/// will: keyed from the owning project's root and named after it, so a sheet
/// nested in a child sheet is keyed through that sheet (#478). A project root
/// or a loose file is its own root. A child sheet that several projects of one
/// folder place has an entry for each, since each reads its own records. A
/// `project_name` that is no owning project's is refused, since symbols keyed
/// to it would fail every later write.
pub(super) fn locate_sheet_parents(
    parent_path: &Path,
    parent_uuid: &str,
    project_name: Option<&str>,
) -> Result<Vec<SheetParent>, CallToolResult> {
    let alone = || {
        Some(vec![TopLevelSheet {
            schematic: parent_path.to_path_buf(),
            uuid: parent_uuid.to_owned(),
        }])
    };
    let own_root = |project_name: String,
                    root_uuid: &str,
                    top_level_sheets: Option<Vec<TopLevelSheet>>| SheetParent {
        project_name,
        top_level_sheets,
        instance_paths: vec![format!("/{root_uuid}")],
        is_root: true,
    };
    // A root needs no hierarchy walk, which would refuse one that predates
    // root UUIDs before this write could add it. Its project may key it to
    // another uuid and list other top-level sheets beside it; a file its
    // project does not list is no root, and is resolved as any other sheet.
    let project_file = parent_path.with_extension("kicad_pro");
    if project_file.is_file() {
        let listed = crate::tools::listed_top_level_sheets(&project_file);
        let root_uuid = listed
            .iter()
            .find(|(sheet, _)| crate::tools::same_schematic_document(sheet, parent_path))
            .map(|(_, uuid)| uuid.clone().unwrap_or_else(|| parent_uuid.to_owned()));
        if let Some(root_uuid) = root_uuid {
            let name = project_name_for(parent_path);
            check_project_name(parent_path, std::slice::from_ref(&name), project_name)?;
            let sheets =
                crate::tools::key_top_level_sheets(listed, Some((parent_path, parent_uuid)));
            return Ok(vec![own_root(name, &root_uuid, sheets)]);
        }
    }
    let owners = crate::tools::resolve_schematic_owners(parent_path)
        .map_err(|error| error.into_tool_result())?;
    if owners.is_empty() {
        return Ok(vec![own_root(
            project_name
                .map(str::to_owned)
                .unwrap_or_else(|| project_name_for(parent_path)),
            parent_uuid,
            alone(),
        )]);
    }
    let names: Vec<String> = owners
        .iter()
        .map(SchematicOwnership::project_name)
        .collect();
    check_project_name(parent_path, &names, project_name)?;
    Ok(owners
        .into_iter()
        .map(|owner| SheetParent {
            project_name: owner.project_name(),
            is_root: crate::tools::same_schematic_document(&owner.root_schematic, parent_path),
            top_level_sheets: Some(owner.top_level_sheets),
            instance_paths: owner.instance_paths,
        })
        .collect())
}

/// Where a new sheet goes in one project that places its parent.
pub(super) struct NewSheetPlace {
    pub(super) located: SheetParent,
    /// The parent's instance path in the project.
    pub(super) path: String,
    pub(super) page: String,
}

/// A place in each project that places `parent_path`, on a page that is free
/// in that project.
pub(super) fn places_for_new_sheet(
    parent_path: &Path,
    parent_uuid: &str,
    parent: &cse::Schematic,
    project_name: Option<&str>,
    operation: &str,
) -> Result<Vec<NewSheetPlace>, CallToolResult> {
    locate_sheet_parents(parent_path, parent_uuid, project_name)?
        .into_iter()
        .map(|located| {
            let path = located.single_instance_path(parent_path, operation)?;
            let page = next_free_page(&located, parent_path, parent, &located.project_name)?;
            Ok(NewSheetPlace {
                located,
                path,
                page: page.to_string(),
            })
        })
        .collect()
}

/// The new sheet's block, with its page in every project. `spec` holds the
/// first project's.
pub(super) fn new_sheet_block(spec: HierarchicalSheetSpec<'_>, places: &[NewSheetPlace]) -> String {
    let others: Vec<_> = places
        .iter()
        .skip(1)
        .map(|place| {
            (
                place.located.project_name.as_str(),
                place.path.as_str(),
                place.page.as_str(),
            )
        })
        .collect();
    format_shared_hierarchical_sheet(spec, &others)
}

/// [`verify_committed_sheet`] for every project, and the reply's `sheet` with
/// the first project's page. The other projects' pages are its `shared_with`.
pub(super) fn verify_new_sheet(
    parent_path: &Path,
    sheet_uuid: &str,
    places: &[NewSheetPlace],
    operation: &str,
) -> Result<Value, CallToolResult> {
    let mut sheets = Vec::new();
    for place in places {
        sheets.push(verify_committed_sheet(
            parent_path,
            sheet_uuid,
            &place.located.project_name,
            &place.path,
            &place.page,
            operation,
        )?);
    }
    let mut sheet = sheets.swap_remove(0);
    if let [first, others @ ..] = places
        && !others.is_empty()
    {
        sheet["project"] = json!(first.located.project_name);
        sheet["shared_with"] = others
            .iter()
            .map(|place| json!({ "project": place.located.project_name, "page": place.page }))
            .collect();
    }
    Ok(sheet)
}

/// What a file's symbols must record for one project once a sheet naming it,
/// or one above it, is added or removed.
pub(super) enum ChildLink {
    /// Exactly these paths: the hierarchy was read in full, so any other path
    /// names a sheet that is gone.
    Exact(Vec<String>),
    /// These paths besides the recorded ones, which cannot be proven stale.
    Added(Vec<String>),
    /// No path at all: the project no longer places the file, so its whole
    /// instance record in the file goes.
    Dropped,
}

impl ChildLink {
    pub(super) fn command(
        &self,
        source: &str,
        project_name: &str,
        label: &str,
    ) -> Result<Option<SchematicCommand>, copperpour_sexp::SexpError> {
        match self {
            Self::Exact(paths) => {
                SchematicCommand::set_symbol_instance_paths(source, project_name, paths, label)
            }
            Self::Added(paths) => {
                SchematicCommand::ensure_symbol_instance_paths(source, project_name, paths, label)
            }
            Self::Dropped => {
                SchematicCommand::drop_symbol_instance_project(source, project_name, label)
            }
        }
    }

    /// The child's replacement source and how many symbols it changes, or
    /// `None` when every symbol already records the wanted paths.
    pub(super) fn prepare(
        &self,
        child_path: &Path,
        child_before: &str,
        project_name: &str,
        label: &str,
    ) -> anyhow::Result<Option<(String, usize)>> {
        let Some(command) = self.command(child_before, project_name, label)? else {
            return Ok(None);
        };
        let (after, _) = prepare_command(child_path, child_before, &command)?;
        Ok(Some((after, command.changes.len())))
    }

    /// `mutation_outcome_uncertain` when the committed child does not hold
    /// this link. An exact set must also be the one the project's hierarchy
    /// now gives the file, which is what later writes check.
    pub(super) fn verify(
        &self,
        child_path: &Path,
        project_name: &str,
        operation: &str,
    ) -> Option<CallToolResult> {
        let reason = match read_consistent(child_path) {
            Err(error) => format!("the child file could not be read back: {error}"),
            Ok(committed) => match self.command(&committed, project_name, "readback") {
                Err(error) => format!("the child file's instances could not be read: {error}"),
                Ok(Some(_)) => format!(
                    "the child file's symbols do not record the expected instance paths for \
                     project '{project_name}'"
                ),
                Ok(None) => {
                    let Self::Exact(paths) = self else {
                        return None;
                    };
                    let mut wanted = paths.clone();
                    wanted.sort();
                    wanted.dedup();
                    let owners = crate::tools::resolve_schematic_owners(child_path);
                    let owner = owners.unwrap_or_default().into_iter().find(|owner| {
                        owner.project_name() == project_name && owner.instance_paths != wanted
                    })?;
                    format!(
                        "the project's hierarchy places the child at [{}], not at the \
                         recorded [{}]",
                        owner.instance_paths.join(", "),
                        wanted.join(", ")
                    )
                }
            },
        };
        Some(crate::tools::mutation_outcome_uncertain(
            child_path, operation, reason,
        ))
    }
}

/// One child file and the links it takes, one per project, in one write.
pub(super) struct ChildPatch {
    pub(super) file: PathBuf,
    before: String,
    pub(super) after: String,
    links: Vec<(String, ChildLink)>,
    /// Symbol instance records the links change.
    pub(super) changed: usize,
}

impl ChildPatch {
    pub(super) fn new(file: PathBuf, before: String) -> Self {
        Self {
            file,
            after: before.clone(),
            before,
            links: Vec::new(),
            changed: 0,
        }
    }

    /// Add `project_name`'s link, unless the symbols record it already.
    pub(super) fn link(
        &mut self,
        project_name: &str,
        link: ChildLink,
        label: &str,
    ) -> anyhow::Result<()> {
        if let Some((after, changed)) =
            link.prepare(&self.file, &self.after, project_name, label)?
        {
            self.after = after;
            self.changed += changed;
            self.links.push((project_name.to_owned(), link));
        }
        Ok(())
    }

    /// The link of a project that no longer places the file, or `None` when its
    /// record holds a path from a root the project does not list. That path
    /// belongs to another hierarchy under the same project name, so the record
    /// is left alone.
    pub(super) fn dropped(&self, located: &SheetParent) -> anyhow::Result<Option<ChildLink>> {
        let recorded = project_record_paths(&self.file, &self.before, &located.project_name)?;
        let roots = located.top_level_sheets.iter().flatten();
        let ours = recorded
            .iter()
            .all(|path| roots.clone().any(|root| root.uuid == root_of(path)));
        Ok(ours.then_some(ChildLink::Dropped))
    }

    /// The file's write, or `None` when no link changes it.
    pub(super) fn transition(&self) -> Option<FileTransition> {
        (!self.links.is_empty())
            .then(|| FileTransition::replace(&self.file, self.before.clone(), self.after.clone()))
    }

    pub(super) fn verify(&self, operation: &str) -> Option<CallToolResult> {
        self.links
            .iter()
            .find_map(|(project, link)| link.verify(&self.file, project, operation))
    }
}

/// What `files_below` found under a sheet's file.
pub(super) struct FilesBelow {
    /// Each file reached, that file first, with the hierarchy paths from the
    /// file down to it: `""` for the file itself, `/<sheet uuid>` for a sheet
    /// placed in it, and so on, one per placement.
    pub(super) found: Vec<(PathBuf, Vec<String>)>,
    /// Each file the walk could not take in, with why: one that cannot be
    /// read, or one deeper than [`MAX_HIERARCHY_DEPTH`] sheets below.
    pub(super) left_out: Vec<(PathBuf, String)>,
}

/// Whether `file` can be a target of the transaction journaled in `dir`: not a
/// file outside that folder, nor a symlink.
pub(super) fn joins_transaction(dir: &Path, file: &Path) -> bool {
    let folder = file.parent().and_then(|folder| folder.canonicalize().ok());
    let inside = matches!((folder, dir.canonicalize()), (Some(folder), Ok(root)) if folder.starts_with(&root));
    inside && !std::fs::symlink_metadata(file).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// The files a sheet's file places below it. A file not yet on disk is left
/// out, as is a file already on the way down to it; what a file in `left_out`
/// places is not reached.
pub(super) fn files_below(file: &Path) -> FilesBelow {
    pub(super) fn collect(
        file: &Path,
        suffix: String,
        stack: &mut HashSet<PathBuf>,
        depth: usize,
        found: &mut Vec<(PathBuf, Vec<String>)>,
        left_out: &mut Vec<(PathBuf, String)>,
    ) {
        let canonical = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
        if !file.is_file() || stack.contains(&canonical) {
            return;
        }
        if depth > MAX_HIERARCHY_DEPTH {
            left_out.push((
                file.to_path_buf(),
                format!("lies deeper than {MAX_HIERARCHY_DEPTH} sheets below the placed file"),
            ));
            return;
        }
        let schematic = match cse::Schematic::load(file) {
            Ok(schematic) => schematic,
            Err(error) => {
                left_out.push((file.to_path_buf(), format!("could not be read: {error}")));
                return;
            }
        };
        match found
            .iter_mut()
            .find(|(known, _)| crate::tools::same_schematic_document(known, file))
        {
            Some((_, suffixes)) => suffixes.push(suffix.clone()),
            None => found.push((file.to_path_buf(), vec![suffix.clone()])),
        }
        stack.insert(canonical.clone());
        let dir = parent_dir(file);
        for sheet in schematic.sheets.iter() {
            collect(
                &dir.join(sheet.file()),
                format!("{suffix}/{}", sheet.uuid),
                stack,
                depth + 1,
                found,
                left_out,
            );
        }
        stack.remove(&canonical);
    }
    let (mut found, mut left_out) = (Vec::new(), Vec::new());
    collect(
        file,
        String::new(),
        &mut HashSet::new(),
        0,
        &mut found,
        &mut left_out,
    );
    FilesBelow { found, left_out }
}

/// The root sheet UUID a hierarchy path starts from: `ROOT` for `/ROOT/child`.
fn root_of(path: &str) -> String {
    path.trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// The paths `project_name` records on the placed symbols of `source`, the
/// text of `file`.
fn project_record_paths(
    file: &Path,
    source: &str,
    project_name: &str,
) -> anyhow::Result<Vec<String>> {
    let schematic = cse::Schematic::from_source(file, source)?;
    Ok(schematic
        .symbols
        .iter()
        .flat_map(|symbol| symbol.instance_paths())
        .filter(|(project, _)| project == project_name)
        .map(|(_, path)| path)
        .collect())
}

/// Unlink a deleted sheet's file, and every file below it, where other sheets
/// still place them, in each project that placed the sheet. A file is left out
/// when nothing changes, nothing else places it, the hierarchy cannot be read
/// in full to prove which of its paths are gone, it cannot be read or patched,
/// or it lies past the depth limit; none of these stops the sheet itself being
/// deleted. A file that no placement remains for has the project's whole
/// symbol-instance record dropped from it, unless that record holds a path from
/// a root the project does not list, which belongs to another hierarchy under
/// the same project name; that record is then left alone. If that file cannot
/// be read or patched, the error is returned, before anything is written, so
/// the record is never left behind silently.
/// The transaction's journal root is the parent's folder, so a file outside
/// it cannot join the transaction: such a file keeps its record, and the
/// delete still goes through. A symlink is skipped for the same reason.
pub(super) fn remaining_child_links(
    parent_path: &Path,
    parent_uuid: &str,
    child_path: &Path,
    sheet_uuid: &str,
) -> Result<Vec<ChildPatch>, CallToolResult> {
    let Ok(parents) = locate_sheet_parents(parent_path, parent_uuid, None) else {
        return Ok(Vec::new());
    };
    let mut unlinks = Vec::new();
    for (file, _) in files_below(child_path).found {
        if !joins_transaction(&parent_dir(parent_path), &file) {
            continue;
        }
        // A dropped record that cannot be removed is an error; other files
        // that cannot be edited are left out and keep their records.
        let mut patch = None;
        for located in &parents {
            let Some(live) = located.live_paths_of(&file) else {
                continue;
            };
            let below_deleted = |path: &String| {
                located
                    .instance_paths
                    .iter()
                    .any(|parent| path.starts_with(&format!("{parent}/{sheet_uuid}")))
            };
            let remaining: Vec<String> = live
                .into_iter()
                .filter(|path| !below_deleted(path))
                .collect();
            let dropped = remaining.is_empty();
            if patch.is_none() {
                patch = match read_consistent(&file) {
                    Ok(before) => Some(ChildPatch::new(file.clone(), before)),
                    Err(error) if dropped => {
                        return Err(malformed_child(&file, &error.to_string()));
                    }
                    Err(_) => continue,
                };
            }
            let patch = patch.as_mut().expect("read above");
            let link = if dropped {
                match patch.dropped(located) {
                    Ok(Some(link)) => link,
                    Ok(None) => continue,
                    Err(error) => return Err(malformed_child(&file, &error.to_string())),
                }
            } else {
                ChildLink::Exact(remaining)
            };
            match patch.link(
                &located.project_name,
                link,
                "Unlink deleted sheet's symbols",
            ) {
                Err(error) if dropped => return Err(malformed_child(&file, &error.to_string())),
                _ => {}
            }
        }
        unlinks.extend(patch);
    }
    Ok(unlinks)
}

/// A dropped child that cannot be read or patched stops the delete before
/// anything is written, with its path named.
fn malformed_child(file: &Path, reason: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: file.display().to_string(),
            reason: reason.to_owned(),
        },
        format!(
            "Cannot delete the sheet: {} cannot be patched ({reason}). Nothing was written.",
            file.display()
        ),
    )
}

#[cfg(test)]
mod transaction_failure_tests {
    use super::*;
    use crate::mcp::protocol::ToolContent;

    fn failure(error: SexpError, journal: Option<&str>) -> TransactionFailure {
        TransactionFailure {
            error,
            journal: journal.map(|path| Path::new(path).into()),
        }
    }

    fn text_of(result: &CallToolResult) -> &str {
        match &result.content[0] {
            ToolContent::Text { text } => text,
            _ => panic!("expected text content"),
        }
    }

    #[test]
    fn a_failure_with_a_retained_journal_names_the_journal() {
        let io = SexpError::Io(std::io::Error::other("disk full"));
        let result = transaction_failure_result(
            failure(io, Some("/proj/.copperpour-journal-1.json")),
            "delete_sheet",
        )
        .unwrap();
        let text = text_of(&result);
        assert!(text.contains("mutation_outcome_uncertain"), "{text}");
        assert!(text.contains("/proj/.copperpour-journal-1.json"), "{text}");
        assert!(text.contains("transaction status /proj`"), "{text}");
        assert!(text.contains("disk full"), "{text}");
    }

    #[test]
    fn a_failure_without_a_journal_propagates_for_dispatch() {
        let io = SexpError::Io(std::io::Error::other("disk full"));
        let error = transaction_failure_result(failure(io, None), "delete_sheet").unwrap_err();
        assert!(matches!(error, SexpError::Io(_)), "{error:?}");
    }

    #[test]
    fn a_readback_mismatch_propagates_even_with_a_journal() {
        let mismatch = SexpError::ReadbackMismatch {
            path: PathBuf::from("/proj/root.kicad_sch"),
        };
        let error = transaction_failure_result(
            failure(mismatch, Some("/proj/.copperpour-journal-1.json")),
            "delete_sheet",
        )
        .unwrap_err();
        assert!(
            matches!(error, SexpError::ReadbackMismatch { .. }),
            "{error:?}"
        );
    }
}
