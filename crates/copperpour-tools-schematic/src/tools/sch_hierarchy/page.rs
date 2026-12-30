//! `set_page` and `set_schematic_title_block` — page size and title-block
//! edits across a schematic and its hierarchy, with the verified multi-file
//! commit they share.

use super::create::paper_dimensions;
use super::sheet_files::{MAX_HIERARCHY_DEPTH, parent_dir};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::title_block_args::{self, TitleBlockUpdate};
use crate::tools::{ToolContext, get_path, invalid_arg, opt_str, require_str};
use copperpour_sexp::schematic::sheet_files;
use copperpour_sexp::title_block::TitleBlock;
use copperpour_sexp::writer::{read_consistent, write_atomic_if_unchanged};
use copperpour_sexp::{FileTransition, commit_file_transaction, parse_sexp};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) async fn handle_set_page(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let size = match require_str(args, "size") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let portrait = args["portrait"].as_bool().unwrap_or(false);

    let dims = match paper_dimensions(&size) {
        Ok(dims) => dims,
        Err(e) => return Ok(e),
    };
    let (w, h) = if portrait { (dims.1, dims.0) } else { dims };

    let node = if portrait {
        format!("(paper \"{size}\" portrait)")
    } else {
        format!("(paper \"{size}\")")
    };

    let mut content = read_consistent(&sch_path)?;
    let expected = content.clone();
    match content.find("(paper ") {
        Some(start) => {
            let end = start
                + content[start..]
                    .find(')')
                    .map(|p| p + 1)
                    .unwrap_or(content.len() - start);
            content.replace_range(start..end, &node);
        }
        None => {
            // A freshly created blank sheet has no paper node; it belongs in
            // the header, right after the uuid.
            let anchor = content
                .find("(uuid ")
                .and_then(|p| content[p..].find(')').map(|q| p + q + 1))
                .unwrap_or_else(|| content.find('\n').map(|p| p + 1).unwrap_or(0));
            let paper = copperpour_sexp::writer::as_written_into(&format!("\n  {node}"), &content);
            content.insert_str(anchor, &paper);
        }
    }
    write_atomic_if_unchanged(&sch_path, &expected, &content)?;

    Ok(CallToolResult::json(&json!({
        "size": size,
        "portrait": portrait,
        "width_mm": w,
        "height_mm": h
    })))
}

/// One sheet file `set_schematic_title_block` edits: the exact source it was
/// read as, and the title block in it.
struct TitleBlockTarget {
    path: PathBuf,
    source: String,
    block: TitleBlock,
}

/// `schematic` alone, or for `hierarchy` it and every sheet file below it,
/// each once, in the order a depth-first walk first reaches them. Refuses a
/// missing sheet file, or a title block the model cannot hold, before
/// anything is written.
fn title_block_targets(
    schematic: &Path,
    hierarchy: bool,
) -> anyhow::Result<Result<Vec<TitleBlockTarget>, CallToolResult>> {
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![(schematic.to_path_buf(), 0usize)];
    while let Some((path, depth)) = pending.pop() {
        if !seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone())) {
            continue;
        }
        if depth > MAX_HIERARCHY_DEPTH {
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::UnsupportedCapability {
                    capability: "sheet_hierarchy_deeper_than_limit".to_string(),
                    kicad_version: None,
                },
                format!(
                    "The hierarchy below '{}' is deeper than {MAX_HIERARCHY_DEPTH} sheets. No \
                     sheet was modified.",
                    schematic.display()
                ),
            )));
        }
        let source = read_consistent(&path)?;
        let tree = parse_sexp(&source)?;
        let block = match copperpour_sexp::title_block::read(&tree) {
            Ok(block) => block,
            Err(error) => return Ok(Err(title_block_args::unrepresentable(&path, &error))),
        };
        if hierarchy {
            let dir = parent_dir(&path);
            // Reversed so the stack visits sheets in file order.
            for file in sheet_files(&tree).into_iter().rev() {
                let child = dir.join(file);
                if !child.is_file() {
                    return Ok(Err(CallToolResult::error_kind(
                        ToolErrorKind::file_not_found(&child),
                        format!(
                            "Sheet file '{}', placed by '{}', does not exist. No sheet was \
                             modified; restore it, or use scope 'sheet'.",
                            child.display(),
                            path.display()
                        ),
                    )));
                }
                pending.push((child, depth + 1));
            }
        }
        targets.push(TitleBlockTarget {
            path,
            source,
            block,
        });
    }
    Ok(Ok(targets))
}

/// Write `transitions` as one transaction, journaled beside `root`, the
/// project's root schematic or a loose sheet, where recovery looks. `sheets`
/// are the sheets the edit was planned for, written or not. Refused with
/// nothing written when one lies outside that directory, while KiCad holds
/// `root` or one of them open, or when a sheet changed after it was read.
pub(crate) fn commit_sheets(
    root: &Path,
    sheets: &[&Path],
    transitions: Vec<FileTransition>,
) -> anyhow::Result<Result<(), CallToolResult>> {
    let journal_dir = parent_dir(root);
    let journal_root = journal_dir.canonicalize()?;
    if let Some(outside) = sheets.iter().find(|path| {
        !path
            .canonicalize()
            .is_ok_and(|path| path.starts_with(&journal_root))
    }) {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: "sheet_outside_project_directory".to_string(),
                kicad_version: None,
            },
            format!(
                "Sheet file '{}' lies outside the project directory '{}', where the \
                 transaction journal is kept. No sheet was modified.",
                outside.display(),
                journal_dir.display()
            ),
        )));
    }
    // Eeschema locks only the root schematic and saves every sheet from
    // memory, so the root's lock guards sheets the transaction never names;
    // the transaction checks its own targets again as it writes them. An
    // unchanged sheet is checked too: the editor may hold a newer one.
    for path in std::iter::once(root).chain(sheets.iter().copied()) {
        copperpour_sexp::writer::ensure_kicad_design_document_is_closed(path)?;
    }
    if !transitions.is_empty()
        && let Err(error) = commit_file_transaction(&journal_dir, transitions)
    {
        return match stale_sheet_refusal(&error) {
            Some(refusal) => Ok(Err(refusal)),
            None => Err(error.into()),
        };
    }
    Ok(Ok(()))
}

/// [`commit_sheets`] for an edit of `sheets` that holds in every project
/// placing `schematic`, journaled beside the first one's root. The writer
/// refuses it while KiCad holds any of their roots open.
pub(crate) fn commit_sheet_edit(
    schematic: &Path,
    sheets: &[&Path],
    transitions: Vec<FileTransition>,
) -> anyhow::Result<Result<(), CallToolResult>> {
    let root = match crate::tools::resolve_schematic_owners(schematic) {
        Ok(owners) => owners.first().map(|owner| owner.editor_schematic()),
        Err(error) => return Ok(Err(error.into_tool_result())),
    };
    commit_sheets(root.as_deref().unwrap_or(schematic), sheets, transitions)
}

/// A commit refused because a sheet changed after it was read. That check
/// runs before the journal is written, so a before-image conflict changed
/// nothing. Any other failure (a stuck older journal, or a write that did not
/// stay durable) is returned as it is for dispatch to classify.
pub(crate) fn stale_sheet_refusal(error: &copperpour_sexp::SexpError) -> Option<CallToolResult> {
    let copperpour_sexp::SexpError::TransactionConflict {
        path,
        kind: copperpour_sexp::TransactionConflictKind::BeforeImage,
        ..
    } = error
    else {
        return None;
    };
    Some(CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![path.display().to_string()],
        },
        format!(
            "'{}' changed after it was read, so no sheet was modified. Reload and retry.",
            path.display()
        ),
    ))
}

pub(super) async fn handle_set_schematic_title_block(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "set_schematic_title_block";
    let schematic = get_path(args, "schematic")?;
    let scope = opt_str(args, "scope").unwrap_or("sheet");
    if !matches!(scope, "sheet" | "hierarchy") {
        return Ok(invalid_arg(
            "scope",
            format!("must be 'sheet' or 'hierarchy', got '{scope}'"),
        ));
    }
    let update = match TitleBlockUpdate::from_arguments(args) {
        Ok(update) => update,
        Err(error) => return Ok(error),
    };
    if !schematic.is_file() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&schematic),
            format!("Schematic '{}' not found", schematic.display()),
        ));
    }

    let targets = match title_block_targets(&schematic, scope == "hierarchy")? {
        Ok(targets) => targets,
        Err(refusal) => return Ok(refusal),
    };
    let mut sheets = Vec::new();
    let mut transitions = Vec::new();
    for TitleBlockTarget {
        path,
        source,
        block,
    } in targets
    {
        let intended = update.applied_to(&block);
        let changed = intended != block;
        if changed {
            let replacement = copperpour_sexp::title_block::replace(&source, &intended)?;
            transitions.push(FileTransition::replace(&path, source, replacement));
        }
        sheets.push((path, block, intended, changed));
    }
    let paths: Vec<&Path> = sheets.iter().map(|(path, ..)| path.as_path()).collect();
    if let Err(refusal) = commit_sheet_edit(&schematic, &paths, transitions)? {
        return Ok(refusal);
    }

    let committed: Vec<String> = sheets
        .iter()
        .filter(|(.., changed)| *changed)
        .map(|(path, ..)| path.display().to_string())
        .collect();
    let mut results = Vec::new();
    let mut unproven = Vec::new();
    for (path, before, intended, changed) in sheets {
        let after = if changed {
            match title_block_args::read_back(&path, &intended) {
                Ok(after) => after,
                Err(reason) => {
                    unproven.push((path, reason));
                    continue;
                }
            }
        } else {
            intended
        };
        results.push(json!({
            "file": path.display().to_string(),
            "title_block": title_block_args::to_json(&after),
            "changed": after.changed_from(&before),
        }));
    }

    if let Some((path, _)) = unproven.first() {
        let reasons: Vec<String> = unproven
            .iter()
            .map(|(path, reason)| format!("{}: {reason}", path.display()))
            .collect();
        return Ok(crate::tools::mutation_outcome_uncertain(
            path,
            OPERATION,
            format!(
                "{}. The transaction replaced {}.",
                reasons.join("; "),
                committed.join(", ")
            ),
        ));
    }

    Ok(CallToolResult::json(&json!({
        "schematic": schematic.display().to_string(),
        "scope": scope,
        "sheets": results,
        "source": "file",
        "saved": true
    })))
}
