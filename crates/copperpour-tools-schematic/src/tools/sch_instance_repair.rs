//! `repair_instance_metadata`: a sheet's placed-symbol instance records made
//! to match its project, so the writes that refuse them as `stale_target`
//! can proceed (#128).
//!
//! A record is dropped only when it is dead. Under the owning project's name,
//! that is a path its sheet tree does not give the file, which eeschema prunes
//! on loading the project (`eeschema/sch_screen.cpp:1628-1636` at 10.0.6) and
//! `add_hierarchical_sheet` relinks by. When several projects of one folder
//! place the sheet, each one's records are repaired.
//!
//! Under another name, [`judge`] asks for evidence. The candidates, among which
//! `resolve_schematic_owners` finds the owners, are only the project files in
//! the sheet's directory and those above it, so a project in another directory
//! that places the sheet through `../` is not seen, and a name no candidate
//! defines may be a live project's (#2045). A record that may be one is kept
//! and named, and the repair refused, until the caller names its project in
//! `drop_projects`. The owning project's missing paths are added, each with the
//! reference and unit of a dropped record at that path, as a renamed project's
//! records keep theirs, else with the symbol's Reference and unit.

use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::sch_hierarchy::{commit_sheets, load_saved_hierarchy};
use crate::tools::{
    ProjectInstances, SchematicOwnership, ToolContext, ToolDef, get_path, invalid_arg, opt_str,
    opt_str_list,
};
use copperpour_schematic_editor::Schematic;
use copperpour_sexp::writer::{apply_edits, find_direct_child_blocks};
use copperpour_sexp::{
    DocumentRevision, FileTransition, SchematicCommand, SexpEdit, parse_sexp, prepare_command,
    read_consistent,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const OPERATION: &str = "repair_instance_metadata";

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "repair_instance_metadata",
        "Repair the symbol instance records that make writes to a sheet fail as \
         stale_target: drop the owning project's paths its sheet tree no longer gives the \
         file and other projects' records proven dead, and add the owning project's missing \
         paths. Projects in one folder that share the sheet are repaired together. A record \
         that may belong to another project, such as one placing the sheet through ../, is \
         kept and named, and the repair refused unless drop_projects names its project. The \
         dry run lists each dropped record's lost_references. \
         Defaults to a dry run; apply requires its plan_revision \
         and is refused while KiCad holds the sheet or its project's root schematic open.",
        json!({
            "type": "object",
            "properties": {
                "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                "dry_run": {
                    "type": "boolean",
                    "default": true,
                    "description": "Report the plan without changing the sheet"
                },
                "expected_plan_revision": {
                    "type": "string",
                    "description": "Exact plan_revision returned by a current dry run; required for apply"
                },
                "drop_projects": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Projects whose records to drop though they may be live, as named in the dry run's keep. Each loses the references the sheet stores for it"
                }
            },
            "required": ["schematic"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_repair_instance_metadata(args, ctx).await }
    )
}

/// The project a sheet's records are judged against.
struct Owner {
    /// Its name, and the paths its sheet tree gives the file, sorted.
    instances: ProjectInstances,
    /// The project's root schematic, or the sheet itself when no project
    /// owns it; the transaction is journaled beside it.
    root: PathBuf,
    /// The uuids of the sheet files below `root`.
    sheets: Vec<String>,
}

impl Owner {
    /// Every project that owns the sheet at `path`, or the sheet itself.
    fn all_of(path: &Path, own_uuid: &str) -> Result<Vec<Self>, CallToolResult> {
        let owners = crate::tools::resolve_schematic_owners(path)
            .map_err(|error| error.into_tool_result())?;
        if owners.is_empty() {
            return Ok(vec![Self {
                instances: ProjectInstances {
                    project_name: crate::tools::project_name_for(path),
                    instance_paths: vec![format!("/{own_uuid}")],
                },
                root: path.to_path_buf(),
                sheets: Vec::new(),
            }]);
        }
        owners.into_iter().map(Self::of).collect()
    }

    fn of(owner: SchematicOwnership) -> Result<Self, CallToolResult> {
        // Eeschema keys a second top-level sheet's files by paths
        // this project's walk does not give.
        crate::tools::sch_annotate::sole_top_level_sheet(
            &owner.project_file,
            &owner.root_schematic,
            &owner.root_uuid,
        )
        .map_err(|reason| invalid_arg("schematic", &reason))?;
        // A tree that cannot be walked proves nothing about any record.
        let sheets = load_saved_hierarchy(&owner.root_schematic)
            .map(|hierarchy| hierarchy.files)
            .unwrap_or_default()
            .iter()
            .skip(1)
            // A sheet with a project file of its own can still be a root.
            .filter(|file| {
                let project = file.path.with_extension("kicad_pro");
                matches!(project.try_exists(), Ok(false))
            })
            .filter_map(|file| file.tree.find_str("uuid").map(str::to_owned))
            .collect();
        Ok(Self {
            instances: owner.instances(),
            root: owner.root_schematic,
            sheets,
        })
    }
}

/// What another project's record is judged by.
struct Evidence<'a> {
    owners: &'a [ProjectInstances],
    candidates: &'a BTreeSet<PathBuf>,
    /// The uuids of the sheet files below the owners' roots, this sheet's
    /// among them, that have no project file of their own. A path that starts
    /// at one was saved when it was a root.
    /// The owners' own roots are not among them: a copied project keeps its
    /// root's uuid, so such a path may be a live project's.
    sheets: &'a BTreeSet<String>,
    /// The caller's `drop_projects`.
    named: &'a [String],
}

/// Whether another project's record is to be dropped, or else why it is kept.
/// `differs`: the symbol has a record with another reference at the same path.
fn judge(
    project: &str,
    record: &str,
    differs: bool,
    evidence: &Evidence<'_>,
) -> Result<String, String> {
    if evidence.named.iter().any(|named| named == project) {
        return Ok("drop_projects names its project".to_owned());
    }
    if let Some(file) = evidence
        .candidates
        .iter()
        .find(|file| crate::tools::project_name_for(file) == project)
    {
        return Err(format!(
            "{} defines project '{project}', which may share this sheet",
            file.display()
        ));
    }
    if let Some(owner) = evidence
        .owners
        .iter()
        .find(|owner| owner.instance_paths.iter().any(|path| path == record))
    {
        let owner = &owner.project_name;
        return if differs {
            Err(format!(
                "project '{owner}' places the sheet at this path too, and another record \
                 there holds another reference"
            ))
        } else {
            Ok(format!(
                "project '{owner}' places the sheet at this path, as after a rename"
            ))
        };
    }
    let start = record.trim_start_matches('/').split('/').next();
    if start.is_some_and(|start| evidence.sheets.contains(start)) {
        return Ok(
            "its path starts at this sheet or another of its project's child sheets, which has \
             no project file of its own"
                .to_owned(),
        );
    }
    Err(format!(
        "project '{project}' may be in another folder and still place this sheet: no project \
         file beside or above the sheet defines it, which does not show that it is gone"
    ))
}

/// One record of the sheet, and the symbols that carry it.
#[derive(Default)]
struct Entry {
    reason: String,
    symbols: Vec<String>,
    /// Each symbol's uuid and the reference the record gives it.
    references: Vec<(String, String)>,
}

type Entries = BTreeMap<(String, String), Entry>;

fn note(
    entries: &mut Entries,
    project: &str,
    path: &str,
    reason: String,
    symbol: &str,
    held: Option<(String, String)>,
) {
    let entry = entries
        .entry((project.to_owned(), path.to_owned()))
        .or_default();
    entry.reason = reason;
    entry.symbols.push(symbol.to_owned());
    entry.references.extend(held);
}

/// `entries` for the reply. `references` is the key for the references the
/// records hold; without it neither those nor the reason is listed.
fn listed(entries: &Entries, references: Option<&str>) -> Vec<Value> {
    entries
        .iter()
        .map(|((project, path), entry)| {
            let mut symbols = entry.symbols.clone();
            symbols.sort();
            let mut item = json!({ "project": project, "path": path, "symbols": symbols });
            if let Some(key) = references {
                let held: BTreeSet<_> = entry.references.iter().map(|(_, held)| held).collect();
                item["reason"] = json!(entry.reason);
                item[key] = json!(held);
            }
            item
        })
        .collect()
}

/// `content` with each placed symbol's `(instances …)` block cut out, line and
/// all: what a repair must leave byte for byte.
fn outside_instances(content: &str) -> String {
    let headed =
        |block: &str, head: &str| parse_sexp(block).is_ok_and(|node| node.head() == Some(head));
    let mut edits = Vec::new();
    for (start, end) in find_direct_child_blocks(content, "kicad_sch") {
        let item = &content[start..end];
        if !headed(item, "symbol") {
            continue;
        }
        for (child_start, child_end) in find_direct_child_blocks(item, "symbol") {
            if headed(&item[child_start..child_end], "instances") {
                let (from, to) = whole_lines(content, start + child_start, start + child_end);
                edits.push(SexpEdit::delete(from, to));
            }
        }
    }
    apply_edits(content.to_owned(), edits)
}

/// `start..end` widened to its whole lines when nothing else is on them, as
/// `copperpour_sexp`'s own deletions widen theirs.
fn whole_lines(content: &str, start: usize, end: usize) -> (usize, usize) {
    let line_start = content[..start]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let line_end = content[end..]
        .find('\n')
        .map_or(content.len(), |newline| end + newline + 1);
    if content[line_start..start].trim().is_empty() && content[end..line_end].trim().is_empty() {
        (line_start, line_end)
    } else {
        (start, end)
    }
}

/// What the repair would do to the sheet as read.
struct Plan {
    /// At least one, the first being the reply's `project`.
    projects: Vec<ProjectInstances>,
    /// The first project's [`Owner::root`].
    root: PathBuf,
    /// Its `references` are those the repaired sheet no longer holds.
    drop: Entries,
    add: Entries,
    keep: Entries,
    /// The sheet's text once repaired; `None` when nothing changes.
    prepared: Option<String>,
    /// Why the repaired sheet would still be refused, if it would.
    stale_after: Option<String>,
    revision: String,
}

impl Plan {
    fn json(&self, status: &str, applied: bool) -> Value {
        let mut reply = json!({
            "status": status,
            "plan_revision": self.revision,
            "drop": listed(&self.drop, Some("lost_references")),
            "add": listed(&self.add, None),
            "keep": listed(&self.keep, Some("references")),
            "stale_after": self.stale_after,
            "applied": applied,
            "source": "file"
        });
        ProjectInstances::report(&self.projects, &mut reply);
        reply
    }
}

fn plan(
    path: &Path,
    content: &str,
    named: &[String],
) -> anyhow::Result<Result<Plan, CallToolResult>> {
    let schematic = match Schematic::from_source(path, content) {
        Ok(schematic) => schematic,
        Err(error) => {
            return Ok(Err(invalid_arg(
                "schematic",
                format!("'{}' is not a readable sheet: {error}", path.display()),
            )));
        }
    };
    let Some(own_uuid) = schematic.uuid.clone() else {
        return Ok(Err(invalid_arg(
            "schematic",
            format!(
                "'{}' has no (uuid …), which every instance path of its symbols starts from",
                path.display()
            ),
        )));
    };
    let owners = match Owner::all_of(path, &own_uuid) {
        Ok(owners) => owners,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let root = owners[0].root.clone();
    let sheets: BTreeSet<_> = owners.iter().flat_map(|o| o.sheets.clone()).collect();
    let projects: Vec<_> = owners.into_iter().map(|owner| owner.instances).collect();
    let candidates = match crate::tools::candidate_project_files(path) {
        Ok(candidates) => candidates,
        Err(error) => return Ok(Err(error.into_tool_result())),
    };
    // Without a candidate the sheet only stands in for a project of its name.
    let owned = !candidates.is_empty();
    if let Some(owner) = projects
        .iter()
        .find(|owner| owned && named.contains(&owner.project_name))
    {
        return Ok(Err(invalid_arg(
            "drop_projects",
            format!(
                "project '{}' places this sheet, so its records are repaired, not dropped",
                owner.project_name
            ),
        )));
    }
    let evidence = Evidence {
        owners: &projects,
        candidates: &candidates,
        sheets: &sheets,
        named,
    };
    let (mut drop, mut add, mut keep) = (Entries::new(), Entries::new(), Entries::new());
    for symbol in &schematic.symbols {
        let name = symbol
            .reference()
            .filter(|reference| !reference.is_empty())
            .unwrap_or(symbol.uuid.as_str());
        let mut recorded = BTreeSet::new();
        for instance in symbol.instances() {
            let held = instance
                .reference
                .clone()
                .map(|reference| (symbol.uuid.clone(), reference));
            let (Some(project), Some(record)) = (&instance.project, &instance.path) else {
                let reason = "a record with no project name or no path".to_owned();
                let project = instance.project.clone().unwrap_or_default();
                let record = instance.path.clone().unwrap_or_default();
                note(&mut keep, &project, &record, reason, name, held);
                continue;
            };
            let (project, record) = (project.clone(), record.clone());
            let owner = projects.iter().find(|owner| owner.project_name == project);
            let verdict = match owner {
                Some(owner) if owner.instance_paths.contains(&record) => {
                    if recorded.insert((project.clone(), record.clone())) {
                        continue;
                    }
                    Ok("repeats a record the symbol keeps".to_owned())
                }
                Some(owner) if owned => Ok(format!(
                    "not a sheet instance of this file in project '{}', which eeschema \
                     prunes on loading it",
                    owner.project_name
                )),
                _ => {
                    let differs = symbol.instances().iter().any(|other| {
                        other.path.as_ref() == Some(&record)
                            && other.reference != instance.reference
                    });
                    judge(&project, &record, differs, &evidence)
                }
            };
            match verdict {
                Ok(reason) => note(&mut drop, &project, &record, reason, name, held),
                Err(reason) => note(&mut keep, &project, &record, reason, name, held),
            }
        }
        for owner in &projects {
            for missing in &owner.instance_paths {
                if !recorded.contains(&(owner.project_name.clone(), missing.clone())) {
                    note(
                        &mut add,
                        &owner.project_name,
                        missing,
                        String::new(),
                        name,
                        None,
                    );
                }
            }
        }
    }

    // Another project's block goes or stays whole, so one kept record keeps
    // the project's others.
    let partly_kept: Vec<_> = drop
        .keys()
        .filter(|(project, _)| projects.iter().all(|owner| owner.project_name != *project))
        .filter(|(project, _)| keep.keys().any(|(kept, _)| kept == project))
        .cloned()
        .collect();
    for key in partly_kept {
        let Some(entry) = drop.remove(&key) else {
            continue;
        };
        let reason = format!("another record of project '{}' is kept", key.0);
        let kept = keep.entry(key).or_insert_with(|| Entry {
            reason,
            ..Entry::default()
        });
        kept.symbols.extend(entry.symbols);
        kept.references.extend(entry.references);
    }
    // `drop` is sorted by project, so each name comes once.
    let mut dropped: Vec<String> = drop
        .keys()
        .map(|(project, _)| project.clone())
        .filter(|project| projects.iter().all(|owner| owner.project_name != *project))
        .collect();
    dropped.dedup();
    let owners: Vec<_> = projects
        .iter()
        .map(|owner| (owner.project_name.as_str(), owner.instance_paths.as_slice()))
        .collect();
    let command =
        match SchematicCommand::repair_symbol_instances(content, &owners, &dropped, OPERATION) {
            Ok(command) => command,
            Err(error) => {
                return Ok(Err(invalid_arg(
                    "schematic",
                    format!("its instance records cannot be repaired: {error}"),
                )));
            }
        };
    let prepared = match command {
        None => None,
        Some(command) => {
            let (repaired, _) = prepare_command(path, content, &command)?;
            #[cfg(test)]
            let repaired = fault::prospective(repaired);
            if outside_instances(&repaired) != outside_instances(content) {
                return Ok(Err(CallToolResult::error_kind(
                    ToolErrorKind::StaleTarget {
                        target: path.display().to_string(),
                        reason: "the repair would change the sheet beyond its symbols' \
                             instance records"
                            .to_owned(),
                    },
                    format!(
                        "{OPERATION} checked the sheet it would write and nothing was written: \
                     it would change more than the symbols' instance records"
                    ),
                )));
            }
            Some(repaired)
        }
    };
    // Judged as every write judges the sheet, against the repaired text.
    let mut after = match Schematic::from_source(path, prepared.as_deref().unwrap_or(content)) {
        Ok(after) => after,
        Err(error) => {
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: path.display().to_string(),
                    reason: format!("the repaired sheet would not parse: {error}"),
                },
                format!("{OPERATION} checked the sheet it would write and nothing was written"),
            )));
        }
    };
    // KiCad reads a symbol's instance by its path, whatever project it names.
    let held_after: BTreeSet<_> = after
        .symbols
        .iter()
        .flat_map(|symbol| {
            let uuid = &symbol.uuid;
            symbol.instances().into_iter().filter_map(move |instance| {
                Some(((uuid.clone(), instance.reference?), instance.path?))
            })
        })
        .collect();
    for ((_, record), entry) in &mut drop {
        entry
            .references
            .retain(|held| !held_after.contains(&(held.clone(), record.clone())));
    }
    // A blocked repair leaves the sheet as it is.
    if !keep.is_empty() {
        after = schematic;
    }
    let stale_after = match crate::tools::sheet_instance_context(path, &mut after) {
        Ok(context) => crate::tools::validate_sheet_instance_state(path, &after, &context)
            .err()
            .map(|error| error.to_string()),
        Err(error) => Some(error.to_string()),
    };

    let mut digest = Sha256::new();
    for field in [
        OPERATION,
        &DocumentRevision::of(content).to_string(),
        prepared.as_deref().unwrap_or(""),
    ] {
        digest.update((field.len() as u64).to_le_bytes());
        digest.update(field.as_bytes());
    }
    for (project, record) in keep.keys() {
        digest.update(project.as_bytes());
        digest.update([0]);
        digest.update(record.as_bytes());
        digest.update([0]);
    }
    Ok(Ok(Plan {
        projects,
        root,
        drop,
        add,
        keep,
        prepared,
        stale_after,
        revision: encode_hex(&digest.finalize()),
    }))
}

async fn handle_repair_instance_metadata(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let schematic = get_path(args, "schematic")?;
    let dry_run = match args.get("dry_run") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(dry_run)) => *dry_run,
        Some(_) => return Ok(invalid_arg("dry_run", "must be a boolean")),
    };
    let expected = opt_str(args, "expected_plan_revision");
    if !dry_run && expected.is_none() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "expected_plan_revision".to_owned(),
                reason: "required when dry_run is false".to_owned(),
            },
            "Apply requires the plan revision returned by a current dry run.",
        ));
    }
    let named = match opt_str_list(args, "drop_projects") {
        Ok(named) => named.unwrap_or_default(),
        Err(refusal) => return Ok(refusal),
    };
    if !schematic.is_file() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&schematic),
            format!("Schematic '{}' not found", schematic.display()),
        ));
    }
    let content = read_consistent(&schematic)?;
    let plan = match plan(&schematic, &content, &named)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(refusal),
    };
    // `partial`: the repair applies, and the sheet is still refused for a
    // reason `stale_after` names, such as a unit or reference it does not repair.
    let status = match (
        plan.keep.is_empty(),
        plan.prepared.is_some(),
        plan.stale_after.is_some(),
    ) {
        (false, _, _) => "blocked",
        (true, false, _) => "noop",
        (true, true, false) => "ready",
        (true, true, true) => "partial",
    };
    if dry_run {
        return Ok(CallToolResult::json(&plan.json(status, false)));
    }
    if !plan.keep.is_empty() {
        let reasons: Vec<String> = plan
            .keep
            .iter()
            .map(|((project, path), entry)| format!("{project}:{path}: {}", entry.reason))
            .collect();
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: OPERATION.to_owned(),
                reasons: reasons.clone(),
            },
            format!(
                "No record was changed: these records are not proven dead, so the sheet is \
                 not repaired. To drop a project's records and the references they hold, name \
                 it in drop_projects: {}",
                reasons.join("; ")
            ),
        ));
    }
    if expected != Some(plan.revision.as_str()) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: schematic.display().to_string(),
                reason: "the sheet or its project changed since the dry run that returned \
                         this plan_revision"
                    .to_owned(),
            },
            "No record was changed: run repair_instance_metadata as a dry run again and pass \
             its plan_revision.",
        ));
    }
    let Some(prepared) = plan.prepared.clone() else {
        return Ok(CallToolResult::json(&plan.json(status, false)));
    };
    let transition = FileTransition::replace(&schematic, content.clone(), prepared.clone());
    #[cfg(test)]
    crate::tools::write_hook::run(&schematic);
    if let Err(refusal) = commit_sheets(&plan.root, &[&schematic], vec![transition])? {
        return Ok(refusal);
    }
    #[cfg(test)]
    fault::committed(&schematic);
    match read_consistent(&schematic) {
        // The file holds the checked text byte for byte, so the plan's
        // `stale_after` is the readback's.
        Ok(on_disk) if on_disk == prepared => Ok(CallToolResult::json(&plan.json("applied", true))),
        Ok(_) => Ok(crate::tools::mutation_outcome_uncertain(
            &schematic,
            OPERATION,
            "the file on disk is not the text the transaction wrote",
        )),
        Err(error) => Ok(crate::tools::mutation_outcome_uncertain(
            &schematic,
            OPERATION,
            format!("the sheet could not be read back: {error}"),
        )),
    }
}

/// Faults a test puts in a repair's way: a prepared text in place of the one
/// the command gave, or a save over the file once the commit is done.
#[cfg(test)]
mod fault {
    use std::cell::RefCell;
    use std::path::Path;

    thread_local! {
        static PROSPECTIVE: RefCell<Option<String>> = const { RefCell::new(None) };
        static COMMITTED: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub(super) fn set_prospective(text: String) {
        PROSPECTIVE.with(|slot| *slot.borrow_mut() = Some(text));
    }

    pub(super) fn set_committed(text: String) {
        COMMITTED.with(|slot| *slot.borrow_mut() = Some(text));
    }

    pub(super) fn prospective(prepared: String) -> String {
        PROSPECTIVE
            .with(|slot| slot.borrow_mut().take())
            .unwrap_or(prepared)
    }

    pub(super) fn committed(path: &Path) {
        if let Some(text) = COMMITTED.with(|slot| slot.borrow_mut().take()) {
            std::fs::write(path, text).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;

    use crate::tools::ServerConfig;

    /// The `dead` and `shared` leaf's own uuid: the path of the record it keeps
    /// from being a project's top-level sheet. See the fixtures' README.
    const LEAF_ROOT: &str = "/28a9c51f-ac88-4382-857b-2bd9f911524d";
    const OWNER_A: &str =
        "/0283ae14-46d1-4035-9465-08c9d058cabd/df588be5-ee17-47a5-bff4-d80bef7e7401";
    const OWNER_B: &str =
        "/0283ae14-46d1-4035-9465-08c9d058cabd/b0fe0e7a-f8ee-431e-b018-f905325d2651";
    const OTHER: &str =
        "/e7c1f0eb-0430-4fe2-ae43-7be549a9eaf2/514ce7ab-4c9f-496e-980a-e62e9fef36a0";
    const MID: &str = "/10e35b97-2768-43db-bbd4-069efaa8d3dc/75a3c0c9-a81d-4a69-ae60-c93bcb839c87";
    const NESTED_OWNER: &str = "/bfac27e2-2c6c-46a8-9315-c9b7161f625a/\
        bdff1d21-81be-45f6-8bc4-79b6cdf6dc49/75a3c0c9-a81d-4a69-ae60-c93bcb839c87";

    fn fixture(case: &str, name: &str) -> String {
        copperpour_tool_api::test_support::read_fixture(
            std::path::Path::new("instance_repair")
                .join(case)
                .join(name),
        )
    }

    /// The case's files in `directory`, and its `leaf.kicad_sch`.
    fn case_in(directory: &Path, case: &str) -> PathBuf {
        let source = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
            .join("tests/fixtures/instance_repair")
            .join(case);
        for entry in std::fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), directory.join(entry.file_name())).unwrap();
        }
        directory.join("leaf.kicad_sch")
    }

    fn case(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let leaf = case_in(dir.path(), name);
        (dir, leaf)
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    async fn repair(sheet: &Path, mut args: Value) -> CallToolResult {
        args["schematic"] = json!(sheet.to_str().unwrap());
        served(OPERATION, args).await
    }

    async fn served(tool: &str, args: Value) -> CallToolResult {
        let handler = crate::test_handler(ServerConfig {
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 128, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            }))
            .await
            .expect("tools/call receives a response");
        assert!(response.error.is_none(), "tool errors are MCP results");
        serde_json::from_value(response.result.expect("a result")).expect("an MCP result")
    }

    async fn dry_run(sheet: &Path) -> Value {
        body(&repair(sheet, json!({})).await)
    }

    async fn apply(sheet: &Path, revision: &str) -> CallToolResult {
        repair(
            sheet,
            json!({ "dry_run": false, "expected_plan_revision": revision }),
        )
        .await
    }

    async fn naming(sheet: &Path, projects: Value, revision: Option<&Value>) -> CallToolResult {
        let mut args = json!({ "drop_projects": projects, "dry_run": revision.is_none() });
        if let Some(revision) = revision {
            args["expected_plan_revision"] = revision.clone();
        }
        repair(sheet, args).await
    }

    /// The project, path and `key`'s references of each of a plan's `entries`.
    fn held(entries: &Value, key: &str) -> Vec<(String, String, Value)> {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        entries
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    text(&entry["project"]),
                    text(&entry["path"]),
                    entry[key].clone(),
                )
            })
            .collect()
    }

    fn record(project: &str, path: &str, references: Value) -> (String, String, Value) {
        (project.to_owned(), path.to_owned(), references)
    }

    use copperpour_tool_api::test_support::result_text as text;

    use copperpour_tool_api::test_support::ok_json as body;

    fn refused(result: &CallToolResult, kind: &str) -> String {
        assert_eq!(
            extract_error_kind(result).as_deref(),
            Some(kind),
            "{}",
            text(result)
        );
        text(result).to_string()
    }

    /// The `(project, path)` records, references and units each symbol of the
    /// saved sheet carries, in file order.
    fn records(path: &Path) -> Vec<Vec<(String, String, String, u32)>> {
        Schematic::load(path)
            .unwrap()
            .symbols
            .iter()
            .map(|symbol| {
                symbol
                    .instances()
                    .into_iter()
                    .map(|instance| {
                        (
                            instance.project.unwrap(),
                            instance.path.unwrap(),
                            instance.reference.unwrap(),
                            instance.unit.unwrap(),
                        )
                    })
                    .collect()
            })
            .collect()
    }

    /// The check every refused write runs, on the saved sheet.
    fn refusal(path: &Path) -> Option<String> {
        let mut schematic = Schematic::load(path).unwrap();
        let context = crate::tools::sheet_instance_context(path, &mut schematic).unwrap();
        crate::tools::validate_sheet_instance_state(path, &schematic, &context)
            .err()
            .map(|error| error.to_string())
    }

    /// `source` with each `(project "<project>" …)` block KiCad wrote at three
    /// tabs cut out, line and all.
    fn without_project(source: &str, project: &str) -> String {
        let open = format!("\n\t\t\t(project \"{project}\"\n");
        let mut kept = source.to_owned();
        while let Some(start) = kept.find(&open) {
            let end = start + kept[start..].find("\n\t\t\t)\n").unwrap() + "\n\t\t\t)".len();
            kept.replace_range(start..end, "");
        }
        kept
    }

    #[tokio::test]
    async fn a_dead_record_is_dropped_and_writes_are_no_longer_refused() {
        let (_dir, leaf) = case("dead");
        let before = read(&leaf);
        let stale = refusal(&leaf).expect("the fixture reproduces the refusal");
        assert!(stale.contains(&format!("leaf:{LEAF_ROOT}")), "{stale}");

        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "ready");
        assert_eq!(plan["project"], "owner");
        assert_eq!(plan["instance_paths"], json!([OWNER_B, OWNER_A]));
        assert_eq!(plan["drop"].as_array().unwrap().len(), 1);
        assert_eq!(plan["drop"][0]["project"], "leaf");
        assert_eq!(plan["drop"][0]["path"], LEAF_ROOT);
        assert_eq!(plan["drop"][0]["symbols"], json!(["R1", "R2"]));
        assert_eq!(plan["add"], json!([]));
        assert_eq!(plan["keep"], json!([]));
        assert_eq!(plan["stale_after"], Value::Null);
        assert_eq!(plan["applied"], false);
        assert_eq!(read(&leaf), before, "a dry run writes nothing");

        let applied = body(&apply(&leaf, plan["plan_revision"].as_str().unwrap()).await);
        assert_eq!(applied["status"], "applied");
        assert_eq!(applied["applied"], true);
        // Only the dead blocks go; every other byte of the sheet stays.
        assert_eq!(read(&leaf), without_project(&before, "leaf"));
        let owner = |reference: &str| {
            [OWNER_B, OWNER_A]
                .map(|path| ("owner".to_owned(), path.to_owned(), reference.to_owned(), 1))
                .to_vec()
        };
        // Eeschema wrote R2 first.
        assert_eq!(records(&leaf), vec![owner("R2"), owner("R1")]);
        assert_eq!(refusal(&leaf), None);

        let again = dry_run(&leaf).await;
        assert_eq!(again["status"], "noop");
        assert_eq!(
            body(&apply(&leaf, again["plan_revision"].as_str().unwrap()).await)["status"],
            "noop"
        );
    }

    #[tokio::test]
    async fn apply_needs_the_revision_of_a_current_dry_run() {
        let (_dir, leaf) = case("dead");
        let before = read(&leaf);
        let missing = repair(&leaf, json!({ "dry_run": false })).await;
        assert!(refused(&missing, "invalid_argument").contains("plan revision"));
        refused(&apply(&leaf, "not-a-revision").await, "stale_target");
        assert_eq!(read(&leaf), before);
    }

    /// The shared case's `other` record is what a project in a sibling
    /// directory that places `../owner/leaf.kicad_sch` leaves in the file, so
    /// it goes only when the caller names `other`. The record `kicad-cli`
    /// resaved under no project starts at the leaf itself and is dead.
    #[tokio::test]
    async fn a_project_in_another_folder_keeps_its_references_until_named() {
        let (_dir, leaf) = case("shared");
        let before = read(&leaf);
        let both = || json!(["R1", "R2"]);
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "blocked");
        assert_eq!(
            held(&plan["drop"], "lost_references"),
            [record("", LEAF_ROOT, both())]
        );
        assert_eq!(
            held(&plan["keep"], "references"),
            [record("other", OTHER, both())]
        );
        let message = refused(
            &apply(&leaf, plan["plan_revision"].as_str().unwrap()).await,
            "plan_blocked",
        );
        assert!(message.contains("drop_projects"), "{message}");
        assert_eq!(read(&leaf), before);

        let named = body(&naming(&leaf, json!(["other"]), None).await);
        assert_eq!(named["status"], "ready");
        assert_eq!(
            held(&named["drop"], "lost_references"),
            [
                record("", LEAF_ROOT, both()),
                record("other", OTHER, both())
            ]
        );
        body(&naming(&leaf, json!(["other"]), Some(&named["plan_revision"])).await);
        let owner = |reference: &str| {
            [OWNER_B, OWNER_A]
                .map(|path| ("owner".to_owned(), path.to_owned(), reference.to_owned(), 1))
                .to_vec()
        };
        assert_eq!(records(&leaf), vec![owner("R2"), owner("R1")]);
        assert_eq!(refusal(&leaf), None);
    }

    #[tokio::test]
    async fn an_owning_project_cannot_be_named_for_dropping() {
        let (_dir, leaf) = case("shared");
        let result = naming(&leaf, json!(["owner"]), None).await;
        let message = refused(&result, "invalid_argument");
        assert!(message.contains("project 'owner' places"), "{message}");
    }

    /// A project of the record's name in a directory above the sheet keeps
    /// the record, though its root does not place the sheet.
    #[tokio::test]
    async fn a_project_file_of_the_records_name_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("leaf.kicad_pro"),
            fixture("dead", "owner.kicad_pro"),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("leaf.kicad_sch"),
            fixture("dead", "leaf.kicad_sch"),
        )
        .unwrap();
        let below = dir.path().join("owner");
        std::fs::create_dir(&below).unwrap();
        let leaf = case_in(&below, "dead");
        let before = read(&leaf);

        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "blocked");
        assert_eq!(plan["keep"][0]["project"], "leaf");
        assert_eq!(plan["keep"][0]["path"], LEAF_ROOT);
        let reason = plan["keep"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("leaf.kicad_pro"), "{reason}");
        let named = body(&naming(&leaf, json!(["leaf"]), None).await);
        assert_eq!(named["status"], "ready");
        refused(
            &apply(&leaf, plan["plan_revision"].as_str().unwrap()).await,
            "plan_blocked",
        );
        assert_eq!(read(&leaf), before);
    }

    /// The nested case's leaf keeps the record of `mid`, whose root it was
    /// placed in before `mid.kicad_sch` joined `owner`, and lacks `owner`'s.
    #[tokio::test]
    async fn a_nested_sheet_gains_its_projects_path() {
        let (_dir, leaf) = case("nested");
        assert!(refusal(&leaf).is_some());
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "ready");
        assert_eq!(plan["drop"][0]["project"], "mid");
        assert_eq!(plan["drop"][0]["path"], MID);
        assert_eq!(
            plan["add"],
            json!([{ "project": "owner", "path": NESTED_OWNER, "symbols": ["R1"] }])
        );
        assert_eq!(plan["stale_after"], Value::Null);

        body(&apply(&leaf, plan["plan_revision"].as_str().unwrap()).await);
        assert_eq!(
            records(&leaf),
            vec![vec![(
                "owner".to_owned(),
                NESTED_OWNER.to_owned(),
                "R1".to_owned(),
                1
            )]]
        );
        assert_eq!(refusal(&leaf), None);
    }

    /// The nested case with `mid.kicad_sch` in a folder of its own: with a
    /// `mid.kicad_pro` beside it, `mid` is still a project that shows R7.
    #[tokio::test]
    async fn a_child_sheet_with_its_own_project_file_keeps_its_records() {
        let (dir, leaf) = case("nested");
        let below = dir.path().join("mid");
        std::fs::create_dir(&below).unwrap();
        std::fs::remove_file(dir.path().join("mid.kicad_sch")).unwrap();
        for (file, from, to) in [
            (
                "owner.kicad_sch",
                "\"mid.kicad_sch\"",
                "\"mid/mid.kicad_sch\"",
            ),
            (
                "mid.kicad_sch",
                "\"leaf.kicad_sch\"",
                "\"../leaf.kicad_sch\"",
            ),
            ("leaf.kicad_sch", "(reference \"R1\")", "(reference \"R7\")"),
        ] {
            let source = fixture("nested", file);
            assert!(source.contains(from), "{file}");
            let folder = if file == "mid.kicad_sch" {
                &below
            } else {
                dir.path()
            };
            std::fs::write(folder.join(file), source.replace(from, to)).unwrap();
        }
        assert_eq!(dry_run(&leaf).await["status"], "ready");

        let project = fixture("nested", "owner.kicad_pro");
        std::fs::write(below.join("mid.kicad_pro"), project).unwrap();
        let before = read(&leaf);
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "blocked", "{plan}");
        assert_eq!(plan["drop"], json!([]));
        assert_eq!(
            held(&plan["keep"], "references"),
            [record("mid", MID, json!(["R7"]))]
        );
        refused(
            &apply(&leaf, plan["plan_revision"].as_str().unwrap()).await,
            "plan_blocked",
        );
        assert_eq!(read(&leaf), before);
    }

    /// `owner.kicad_pro` listing `sheets` as its top-level sheets. No tool
    /// lists them, so the entry is written into the project file
    /// `create_project` wrote, as `sch_annotate`'s test does.
    fn list_top_level_sheets(dir: &Path, sheets: Value) {
        let mut settings: Value =
            serde_json::from_str(&fixture("dead", "owner.kicad_pro")).unwrap();
        settings["schematic"]["top_level_sheets"] = sheets;
        std::fs::write(dir.join("owner.kicad_pro"), settings.to_string()).unwrap();
    }

    /// KiCad 10 keys a second top-level sheet's files by paths the project's
    /// walk does not give, so the repair refuses.
    #[tokio::test]
    async fn a_project_with_another_top_level_sheet_is_refused() {
        const NIL: &str = "00000000-0000-0000-0000-000000000000";
        let (dir, leaf) = case("dead");
        let before = read(&leaf);
        list_top_level_sheets(
            dir.path(),
            json!([
                { "uuid": NIL, "name": "owner", "filename": "owner.kicad_sch" },
                { "uuid": "11111111-1111-1111-1111-111111111111", "name": "second",
                  "filename": "second.kicad_sch" }
            ]),
        );
        let message = refused(&repair(&leaf, json!({})).await, "invalid_argument");
        assert!(message.contains("top-level sheets"), "{message}");
        assert_eq!(read(&leaf), before);
    }

    /// A root the project file gives another uuid is keyed by that uuid, as
    /// eeschema keys it (#125), so the plan's paths start at it.
    #[tokio::test]
    async fn a_root_listed_with_another_uuid_keys_the_plan_to_it() {
        const LISTED: &str = "22222222-2222-2222-2222-222222222222";
        let (dir, leaf) = case("dead");
        let before = read(&leaf);
        list_top_level_sheets(
            dir.path(),
            json!([{ "uuid": LISTED, "name": "owner", "filename": "owner.kicad_sch" }]),
        );
        let plan = dry_run(&leaf).await;
        let paths = plan["instance_paths"].as_array().unwrap();
        assert!(!paths.is_empty(), "{plan}");
        for path in paths
            .iter()
            .chain(plan["add"].as_array().unwrap().iter().map(|a| &a["path"]))
        {
            assert!(
                path.as_str().unwrap().starts_with(&format!("/{LISTED}/")),
                "{plan}"
            );
        }
        assert_eq!(read(&leaf), before);
    }

    const LOCK: &str = r#"{"username":"copperpour-test","hostname":"test-host"}"#;

    #[tokio::test]
    async fn a_sheet_kicad_holds_open_is_not_repaired() {
        let (dir, leaf) = case("dead");
        let before = read(&leaf);
        let revision = dry_run(&leaf).await["plan_revision"]
            .as_str()
            .unwrap()
            .to_owned();
        std::fs::write(dir.path().join("~leaf.kicad_sch.lck"), LOCK).unwrap();
        refused(&apply(&leaf, &revision).await, "conflict");
        assert_eq!(read(&leaf), before);
    }

    /// Eeschema locks only a project's root schematic, so the root's lock
    /// guards the sheets below it.
    #[tokio::test]
    async fn a_sheet_below_a_root_kicad_holds_open_is_not_repaired() {
        let (dir, leaf) = case("dead");
        let before = read(&leaf);
        let revision = dry_run(&leaf).await["plan_revision"]
            .as_str()
            .unwrap()
            .to_owned();
        std::fs::write(dir.path().join("~owner.kicad_sch.lck"), LOCK).unwrap();
        refused(&apply(&leaf, &revision).await, "conflict");
        assert_eq!(read(&leaf), before);
    }

    /// A save between the read and the commit, which the transaction refuses.
    #[tokio::test]
    async fn a_sheet_saved_after_the_read_is_not_written() {
        let (_dir, leaf) = case("dead");
        let revision = dry_run(&leaf).await["plan_revision"]
            .as_str()
            .unwrap()
            .to_owned();
        crate::tools::write_hook::set(misreferenced());
        refused(&apply(&leaf, &revision).await, "conflict");
        assert_eq!(read(&leaf), misreferenced());
    }

    const RENAMED_A: &str =
        "/4e248827-0def-461b-af97-fa182d8a4130/24f983cc-504c-4e18-bfb8-690f4a305c3f";
    const RENAMED_B: &str =
        "/4e248827-0def-461b-af97-fa182d8a4130/9b6ba800-6b78-4f4d-9f50-4a619da31709";

    /// The renamed case: project `old`, its leaf placed twice and annotated R1
    /// and R2 at one placement and R3 and R4 at the other, renamed `new` by
    /// renaming its files. The leaf still records `old` at `new`'s own paths;
    /// the repair keeps each placement's reference, writing the leaf as
    /// eeschema saves it in project `new`.
    #[tokio::test]
    async fn a_renamed_projects_records_keep_their_references() {
        let (_dir, leaf) = case("renamed");
        let before = read(&leaf);
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "ready");
        assert_eq!(plan["project"], "new");
        assert_eq!(
            held(&plan["drop"], "lost_references"),
            [
                record("old", RENAMED_A, json!([])),
                record("old", RENAMED_B, json!([]))
            ]
        );
        assert_eq!(plan["keep"], json!([]));
        assert_eq!(
            plan["add"],
            json!([
                { "project": "new", "path": RENAMED_A, "symbols": ["R1", "R2"] },
                { "project": "new", "path": RENAMED_B, "symbols": ["R1", "R2"] }
            ])
        );
        body(&apply(&leaf, plan["plan_revision"].as_str().unwrap()).await);
        assert_eq!(
            read(&leaf),
            before.replace("(project \"old\"", "(project \"new\"")
        );
        let references: Vec<Vec<String>> = records(&leaf)
            .into_iter()
            .map(|symbol| symbol.into_iter().map(|record| record.2).collect())
            .collect();
        assert_eq!(references, [["R1", "R3"], ["R2", "R4"]]);
        assert_eq!(refusal(&leaf), None);
    }

    /// Once `new` no longer places the sheet at one of `old`'s paths, nothing
    /// shows that record dead: a copy of the project keeps the root's uuid.
    /// `old`'s block then stays whole until the caller names it.
    #[tokio::test]
    async fn a_path_from_the_projects_root_it_does_not_give_is_kept() {
        let (dir, leaf) = case("renamed");
        let source = read(&leaf);
        let root = dir.path().join("new.kicad_sch");
        let sheet = Schematic::load(&root)
            .unwrap()
            .sheets
            .iter()
            .find(|sheet| RENAMED_B.ends_with(&sheet.uuid))
            .map(|sheet| sheet.name().to_owned())
            .unwrap();
        let args = json!({ "schematic": root.to_str().unwrap(), "sheet_name": sheet });
        let deleted = served("delete_sheet", args).await;
        assert!(!deleted.is_error, "{}", text(&deleted));
        std::fs::write(&leaf, &source).unwrap();

        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "blocked");
        assert_eq!(plan["drop"], json!([]));
        assert_eq!(
            held(&plan["keep"], "references"),
            [
                record("old", RENAMED_A, json!(["R1", "R2"])),
                record("old", RENAMED_B, json!(["R3", "R4"]))
            ]
        );
        let message = refused(
            &apply(&leaf, plan["plan_revision"].as_str().unwrap()).await,
            "plan_blocked",
        );
        assert!(
            message.contains("project 'old'") && message.contains("drop_projects"),
            "{message}"
        );
        assert_eq!(read(&leaf), source);

        let named = body(&naming(&leaf, json!(["old"]), None).await);
        assert_eq!(named["status"], "ready");
        assert_eq!(
            held(&named["drop"], "lost_references"),
            [
                record("old", RENAMED_A, json!([])),
                record("old", RENAMED_B, json!(["R3", "R4"]))
            ]
        );
    }

    /// `new` was linked to the renamed leaf with each symbol's Reference, beside
    /// `old`'s records. KiCad 10.0.9 shows the last record at a path, so
    /// dropping `old`'s R3 and R4 can rename those parts.
    #[tokio::test]
    async fn a_record_whose_reference_the_owner_does_not_hold_is_kept() {
        let (_dir, leaf) = case("renamed");
        let source = read(&leaf);
        let link = |paths: &[String]| {
            let command =
                SchematicCommand::set_symbol_instance_paths(&source, "new", paths, "link")
                    .unwrap()
                    .unwrap();
            let (linked, _) = prepare_command(&leaf, &source, &command).unwrap();
            std::fs::write(&leaf, linked).unwrap();
        };
        // At the first path both hold R1 and R2, and `new` lacks the second.
        link(&[RENAMED_A.to_owned()]);
        assert_eq!(dry_run(&leaf).await["status"], "ready");

        link(&[RENAMED_A.to_owned(), RENAMED_B.to_owned()]);
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "blocked", "{plan}");
        let reason = plan["keep"][1]["reason"].as_str().unwrap();
        assert!(reason.contains("another reference"), "{reason}");

        let named = body(&naming(&leaf, json!(["old"]), None).await);
        assert_eq!(named["status"], "ready");
        assert_eq!(
            held(&named["drop"], "lost_references"),
            [
                record("old", RENAMED_A, json!([])),
                record("old", RENAMED_B, json!(["R3", "R4"]))
            ]
        );
    }

    /// A sheet no project owns is judged as its own project, keyed at its own
    /// uuid. That shows no other record dead, not even one of a project that
    /// shares the sheet's name.
    #[tokio::test]
    async fn a_loose_sheet_keeps_other_projects_records_until_named() {
        for (stem, dropped) in [("leaf", vec![]), ("owner", vec![("leaf", LEAF_ROOT)])] {
            let dir = tempfile::tempdir().unwrap();
            let sheet = dir.path().join(format!("{stem}.kicad_sch"));
            std::fs::write(&sheet, fixture("dead", "leaf.kicad_sch")).unwrap();
            let kept = [OWNER_B, OWNER_A].map(|path| record("owner", path, json!(["R1", "R2"])));
            let mut lost: Vec<_> = dropped
                .into_iter()
                .map(|(project, path)| record(project, path, json!([])))
                .collect();

            let plan = dry_run(&sheet).await;
            assert_eq!(plan["status"], "blocked", "{stem}");
            assert_eq!(plan["project"], stem);
            assert_eq!(plan["instance_paths"], json!([LEAF_ROOT]));
            assert_eq!(held(&plan["drop"], "lost_references"), lost, "{stem}");
            assert_eq!(held(&plan["keep"], "references"), kept, "{stem}");
            assert!(plan["stale_after"].is_string(), "{stem}: {plan}");

            let named = body(&naming(&sheet, json!(["owner"]), None).await);
            assert_eq!(named["status"], "ready", "{stem}");
            lost.extend(kept);
            assert_eq!(held(&named["drop"], "lost_references"), lost, "{stem}");
            body(&naming(&sheet, json!(["owner"]), Some(&named["plan_revision"])).await);
            assert_eq!(refusal(&sheet), None, "{stem}");
        }
    }

    /// A project file named after the leaf beside it makes the leaf a root of
    /// its own as well as `owner`'s sheet, so its `leaf` record is live too.
    #[tokio::test]
    async fn a_sheet_that_also_roots_a_project_keeps_that_projects_record() {
        let (dir, leaf) = case("dead");
        let before = read(&leaf);
        std::fs::write(
            dir.path().join("leaf.kicad_pro"),
            fixture("dead", "owner.kicad_pro"),
        )
        .unwrap();
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "noop", "{plan}");
        assert_eq!(plan["project"], "leaf");
        assert_eq!(
            plan["shared_with"],
            json!([{ "project": "owner", "instance_paths": [OWNER_B, OWNER_A] }])
        );
        assert_eq!(read(&leaf), before);
    }

    #[tokio::test]
    async fn a_missing_or_uuidless_sheet_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        refused(
            &repair(&dir.path().join("absent.kicad_sch"), json!({})).await,
            "file_not_found",
        );
        // An explicit corruption: the leaf without the `(uuid …)` every path
        // of its symbols starts from.
        let (_dir, leaf) = case("dead");
        let source = fixture("dead", "leaf.kicad_sch").replacen(
            "\n\t(uuid \"28a9c51f-ac88-4382-857b-2bd9f911524d\")",
            "",
            1,
        );
        std::fs::write(&leaf, &source).unwrap();
        let message = refused(&repair(&leaf, json!({})).await, "invalid_argument");
        assert!(message.contains("has no (uuid"), "{message}");
        assert_eq!(read(&leaf), source);
    }

    /// An explicit corruption no tool writes: R2's `leaf` record without its
    /// path string. It is kept, and the sheet not repaired.
    #[tokio::test]
    async fn a_record_with_no_path_is_kept() {
        let (_dir, leaf) = case("dead");
        let source = fixture("dead", "leaf.kicad_sch").replacen(
            &format!("(path \"{LEAF_ROOT}\""),
            "(path",
            1,
        );
        std::fs::write(&leaf, &source).unwrap();
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "blocked");
        let reason = plan["keep"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("no project name or no path"), "{reason}");
        let message = refused(
            &apply(&leaf, plan["plan_revision"].as_str().unwrap()).await,
            "plan_blocked",
        );
        assert!(message.contains("not proven dead"), "{message}");
        assert_eq!(read(&leaf), source);
    }

    /// An explicit corruption: R2's first `owner` record written twice. The
    /// repeat is dropped.
    #[tokio::test]
    async fn a_repeated_record_is_dropped() {
        let (_dir, leaf) = case("dead");
        let record = format!(
            "\t\t\t\t(path \"{OWNER_B}\"\n\t\t\t\t\t(reference \"R2\")\n\
             \t\t\t\t\t(unit 1)\n\t\t\t\t)\n"
        );
        let source =
            fixture("dead", "leaf.kicad_sch").replacen(&record, &format!("{record}{record}"), 1);
        assert_ne!(source, fixture("dead", "leaf.kicad_sch"));
        std::fs::write(&leaf, &source).unwrap();
        let plan = dry_run(&leaf).await;
        let repeat = plan["drop"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["project"] == "owner")
            .expect("the repeat is dropped");
        assert_eq!(repeat["path"], OWNER_B);
        assert!(repeat["reason"].as_str().unwrap().contains("repeats"));
        body(&apply(&leaf, plan["plan_revision"].as_str().unwrap()).await);
        assert_eq!(refusal(&leaf), None);
    }

    /// `delete_sheet` drops the deleted placement's path from the leaf; the
    /// leaf as saved before the delete, put back, still records it.
    #[tokio::test]
    async fn a_path_its_project_no_longer_gives_the_file_is_dropped() {
        let (dir, leaf) = case("dead");
        let root = dir.path().join("owner.kicad_sch");
        let deleted = served(
            "delete_sheet",
            json!({ "schematic": root.to_str().unwrap(), "sheet_name": "Leaf B" }),
        )
        .await;
        assert!(!deleted.is_error, "{}", text(&deleted));
        std::fs::write(&leaf, fixture("dead", "leaf.kicad_sch")).unwrap();

        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "ready");
        assert_eq!(plan["instance_paths"], json!([OWNER_A]));
        let dropped: Vec<(&str, &str)> = plan["drop"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry["project"].as_str().unwrap(),
                    entry["path"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(dropped, vec![("leaf", LEAF_ROOT), ("owner", OWNER_B)]);

        body(&apply(&leaf, plan["plan_revision"].as_str().unwrap()).await);
        let owner = |reference: &str| {
            vec![(
                "owner".to_owned(),
                OWNER_A.to_owned(),
                reference.to_owned(),
                1,
            )]
        };
        assert_eq!(records(&leaf), vec![owner("R2"), owner("R1")]);
        assert_eq!(refusal(&leaf), None);
    }

    /// The dead fixture with R2's first `owner` record naming `C2`, an explicit
    /// corruption no tool writes: a reference that keeps no designator prefix.
    fn misreferenced() -> String {
        fixture("dead", "leaf.kicad_sch").replacen("(reference \"R2\")", "(reference \"C2\")", 1)
    }

    #[tokio::test]
    async fn a_repair_that_leaves_the_sheet_refused_is_partial() {
        let (_dir, leaf) = case("dead");
        std::fs::write(&leaf, misreferenced()).unwrap();
        let plan = dry_run(&leaf).await;
        assert_eq!(plan["status"], "partial");
        let stale = plan["stale_after"].as_str().unwrap();
        assert!(stale.contains("reference"), "{stale}");

        let applied = body(&apply(&leaf, plan["plan_revision"].as_str().unwrap()).await);
        assert_eq!(applied["status"], "applied");
        assert_eq!(applied["stale_after"], plan["stale_after"]);
        assert_eq!(read(&leaf), without_project(&misreferenced(), "leaf"));
        assert!(refusal(&leaf).is_some());
    }

    #[tokio::test]
    async fn apply_refuses_a_sheet_changed_since_the_dry_run() {
        let (_dir, leaf) = case("dead");
        let revision = dry_run(&leaf).await["plan_revision"]
            .as_str()
            .unwrap()
            .to_owned();
        std::fs::write(&leaf, misreferenced()).unwrap();
        refused(&apply(&leaf, &revision).await, "stale_target");
        assert_eq!(read(&leaf), misreferenced());
    }

    /// A fault, not a sheet: the prepared text swapped for the repair's own
    /// with a value changed too, which no correct command writes.
    #[tokio::test]
    async fn a_text_changing_more_than_instance_records_is_not_written() {
        let (_dir, leaf) = case("dead");
        let before = read(&leaf);
        let revision = dry_run(&leaf).await["plan_revision"]
            .as_str()
            .unwrap()
            .to_owned();
        fault::set_prospective(without_project(&before, "leaf").replace("\"10k\"", "\"12k\""));
        let message = refused(&apply(&leaf, &revision).await, "stale_target");
        assert!(
            message.contains("more than the symbols' instance records"),
            "{message}"
        );
        assert_eq!(read(&leaf), before);
    }

    #[tokio::test]
    async fn a_save_over_the_repaired_sheet_is_an_uncertain_outcome() {
        let (_dir, leaf) = case("dead");
        let before = read(&leaf);
        let revision = dry_run(&leaf).await["plan_revision"]
            .as_str()
            .unwrap()
            .to_owned();
        fault::set_committed(before.clone());
        refused(&apply(&leaf, &revision).await, "mutation_outcome_uncertain");
        assert_eq!(read(&leaf), before);
    }

    /// The handler's own checks, called past the dispatch whose schema would
    /// refuse a non-boolean `dry_run` first.
    #[tokio::test]
    async fn the_handler_checks_its_arguments_without_the_schema() {
        let (_dir, leaf) = case("dead");
        let before = read(&leaf);
        let context = ToolContext::<crate::tools::Standalone>::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let schematic = leaf.to_str().unwrap();
        for (args, field) in [
            (
                json!({ "schematic": schematic, "dry_run": "no" }),
                "dry_run",
            ),
            (
                json!({ "schematic": schematic, "dry_run": false }),
                "expected_plan_revision",
            ),
        ] {
            let result = handle_repair_instance_metadata(&args, &context)
                .await
                .unwrap();
            let message = refused(&result, "invalid_argument");
            assert!(message.contains(field), "{message}");
        }
        assert_eq!(read(&leaf), before);
    }
}
