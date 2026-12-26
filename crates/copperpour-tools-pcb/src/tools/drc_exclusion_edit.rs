//! `add_drc_exclusion` and `remove_drc_exclusion`: one DRC exclusion of a
//! project that no KiCad holds, for a board that KiCad 11 saved (#33).
//!
//! KiCad writes the entry that is added. A headless KiCad opens a private copy
//! of the project, runs its DRC, takes the finding back as an exclusion and
//! saves, and the entry in the copy goes into the project unchanged. KiCad is
//! not given the project itself: its save rewrites the board too, and its lock
//! stays behind when it is killed.
//!
//! The kicad-cli DRC that `list_drc_exclusions` runs follows each edit. An
//! addition is done when that DRC reports the finding as newly excluded, a
//! removal when it excludes no finding that only the removed entry explains.
//!
//! A board open in KiCad is refused: in 11.0.0-rc1 its next DRC drops the
//! exclusions `SetBoardDesignRules` added and restores those it removed, as it
//! starts with `BOARD::RecordDRCExclusions`, which rebuilds the list from the
//! markers.

use super::drc_exclusions::{
    self, KICAD_11_CHECKS, Observed, Project, excluded_finding_json, read_if_present,
};
use super::pcb_board::{
    refuse_if_board_open_in_kicad, refuse_if_project_locked_by_kicad, write_project_if_unchanged,
};
use super::verification::project_design_settings_mut;
use super::{ToolContext, ToolDef, drc, get_path, invalid_arg};
use crate::mcp::{
    error::ToolErrorKind,
    protocol::{CallToolResult, ToolContent},
};
use crate::tool;
use crate::tools::cli::{self, DrcViolation, api_server};
use crate::tools::{handler_error_result, mm_text, opt_string, require_str, require_str_list};
use anyhow::Context;
use copperpour_ipc::client::{
    ApiStatusError, DrcTaskEnded, IpcOutcomeUnknown, is_explicit_refusal,
};
use copperpour_ipc::proto::kiapi::board::{DrcErrorType, DrcExclusion, DrcMarker};
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::Path;

const ADD: &str = "add_drc_exclusion";
const REMOVE: &str = "remove_drc_exclusion";

const STORED: &str = "/board/design_settings/drc_exclusions";

/// The checks that compare the board with footprint libraries.
const LIBRARY_CHECKS: &[&str] = &["lib_footprint_issues", "lib_footprint_mismatch"];

/// The copy's library table: it only refers to the one of the user's project.
const LIBRARY_TABLE: &str = r#"(fp_lib_table
  (version 7)
  (lib (name "Project")(type "Table")(uri "${COPPERPOUR_PROJECT}/fp-lib-table")(options "")(descr ""))
)
"#;

/// The checks that compare the board with its schematic: 11.0.0-rc1 gives them
/// `MARKER_PARITY` (`PCB_MARKER::PCB_MARKER`).
const PARITY_CHECKS: &[&str] = &[
    "duplicate_footprints",
    "extra_footprint",
    "footprint_filters_mismatch",
    "footprint_symbol_field_mismatch",
    "footprint_symbol_mismatch",
    "missing_footprint",
    "net_conflict",
];

/// `PCB_MARKER::FromProto` reads no more items of a marker than these.
const KICAD_KEEPS_ITEMS: usize = 4;

pub(super) fn add_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "add_drc_exclusion",
        "Exclude one finding of the saved board's DRC, with the reason it is accepted, as \
         KiCad's DRC dialog does. KiCad itself writes the exclusion, in a private copy of the \
         project; it then goes into the board's .kicad_pro, and a fresh kicad-cli DRC has to \
         report the finding as excluded. Pass `rule`, `description` and the items' `uuid`s \
         as run_drc returns them, from a run without refill_zones. When several findings that \
         are not excluded yet agree in all three, the refusal lists `candidates`; pass the one \
         meant as `candidate`. A finding without items, such as missing_footprint, one that \
         KiCad cannot tell from another and one whose exclusion KiCad cannot read back are \
         refused. Needs KiCad 11's kicad-cli, a board saved by KiCad 11, and the project \
         closed in KiCad.",
        json!({
            "type": "object",
            "properties": {
                "board": {
                    "type": "string",
                    "description": "Path to .kicad_pcb file; the exclusion goes into the .kicad_pro beside it"
                },
                "rule": { "type": "string", "description": "The finding's `rule`" },
                "description": { "type": "string", "description": "The finding's `description`" },
                "item_uuids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "maxItems": 2,
                    "description": "The `uuid` of each of the finding's `items`, in their order"
                },
                "comment": {
                    "type": "string",
                    "description": "Why this finding is accepted, in the user's own words. Ask the user for it; never write one for them."
                },
                "candidate": {
                    "type": "string",
                    "description": "One of the `candidates` of an ambiguous_target refusal, as returned"
                }
            },
            "required": ["board", "rule", "description", "item_uuids", "comment"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_add_drc_exclusion(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly)
}

pub(super) fn remove_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "remove_drc_exclusion",
        "Remove one DRC exclusion from the board's .kicad_pro, so that KiCad reports its \
         finding again. Pass `exclusion` as list_drc_exclusions returns it. A fresh kicad-cli \
         DRC then has to exclude no finding that only this exclusion explains; \
         `still_excluded_findings` lists those on the same items that another exclusion or a \
         custom rule can explain. Needs KiCad 11's kicad-cli, a board saved by KiCad 11, \
         and the project closed in KiCad.",
        json!({
            "type": "object",
            "properties": {
                "board": {
                    "type": "string",
                    "description": "Path to .kicad_pcb file; the exclusion is removed from the .kicad_pro beside it"
                },
                "exclusion": {
                    "type": ["object", "string"],
                    "additionalProperties": true,
                    "description": "The `exclusion` of one entry list_drc_exclusions returns, unchanged"
                }
            },
            "required": ["board", "exclusion"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_remove_drc_exclusion(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly)
}

/// The finding to exclude, as a DRC report gives it.
#[derive(Clone)]
struct Finding {
    error_type: DrcErrorType,
    rule: String,
    description: String,
    item_uuids: Vec<String>,
    candidate: Option<String>,
}

impl Finding {
    fn read(args: &Value) -> Result<Self, CallToolResult> {
        let rule = require_str(args, "rule")?.to_owned();
        let error_type = KICAD_11_CHECKS
            .iter()
            .find(|(_, check)| *check == rule)
            .and_then(|(name, _)| DrcErrorType::from_str_name(name))
            .ok_or_else(|| {
                invalid_arg(
                    "rule",
                    format!("KiCad 11's API has no check named '{rule}', so it cannot exclude it"),
                )
            })?;
        Ok(Self {
            error_type,
            rule,
            description: require_str(args, "description")?.to_owned(),
            item_uuids: require_str_list(args, "item_uuids")?,
            candidate: opt_string(args, "candidate")?,
        })
    }

    /// A report names a marker's first two items; the marker can have more.
    fn is_marker(&self, marker: &DrcMarker) -> bool {
        marker.error_type() == self.error_type
            && marker.description == self.description
            && marker
                .items
                .iter()
                .take(2)
                .map(|item| &item.value)
                .eq(&self.item_uuids)
    }

    fn is_reported(&self, finding: &DrcViolation) -> bool {
        finding.rule == self.rule
            && finding.description == self.description
            && finding
                .items
                .iter()
                .filter_map(|item| item.uuid.as_ref())
                .eq(&self.item_uuids)
    }

    /// Whether `marker`, one of several alike, can be the one meant.
    fn can_mean(&self, marker: &DrcMarker) -> bool {
        self.candidate
            .as_ref()
            .is_none_or(|candidate| *candidate == place(marker))
    }

    /// The one marker that is this finding, not excluded yet, and how many
    /// markers like it are.
    fn choose(&self, markers: &[DrcMarker]) -> Result<(DrcMarker, usize), CallToolResult> {
        let (excluded, open): (Vec<&DrcMarker>, Vec<&DrcMarker>) = markers
            .iter()
            .filter(|marker| self.is_marker(marker))
            .partition(|marker| marker.excluded);
        let mut meant = open.iter().filter(|marker| self.can_mean(marker));
        let Some(&marker) = meant.next() else {
            return Err(if excluded.iter().any(|marker| self.can_mean(marker)) {
                blocked(
                    ADD,
                    "This finding is already excluded, by an exclusion in the project or a \
                     custom rule of severity exclusion.",
                )
            } else if open.is_empty() {
                self.not_found()
            } else {
                self.ambiguous(&open)
            });
        };
        let known_as = identity(marker);
        if meant.any(|other| identity(other) != known_as) {
            return Err(self.ambiguous(&open));
        }
        let same = markers.iter().filter(|other| identity(other) == known_as);
        let same = same.count();
        if same > 1 {
            return Err(blocked(
                ADD,
                format!(
                    "KiCad cannot tell {same} findings at this place apart, so one exclusion \
                     would exclude all of them. Exclude them in KiCad's DRC dialog if each is \
                     accepted."
                ),
            ));
        }
        let items = marker.items.len();
        if items > KICAD_KEEPS_ITEMS {
            return Err(blocked(
                ADD,
                format!(
                    "This finding has {items} items and KiCad reads back only \
                     {KICAD_KEEPS_ITEMS} of an exclusion's, so the exclusion would not match it."
                ),
            ));
        }
        Ok((marker.clone(), excluded.len()))
    }

    fn ambiguous(&self, alike: &[&DrcMarker]) -> CallToolResult {
        CallToolResult::error_kind(
            ToolErrorKind::AmbiguousTarget {
                target: self.rule.clone(),
                candidates: alike.iter().map(|marker| place(marker)).collect(),
            },
            "`candidate` has to name the finding meant. No exclusion was added. Pass one of the \
             `candidates`: they are the places of the findings with this rule and description \
             on these items.",
        )
    }

    fn not_found(&self) -> CallToolResult {
        let reason = "KiCad's DRC of the saved board reports no such finding";
        CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: self.rule.clone(),
                reason: reason.into(),
            },
            format!(
                "{reason}. No exclusion was added. Run run_drc again without refill_zones, \
                 saving a refilled board first, and pass a finding it returns. One on the board \
                 itself or its drawing sheet cannot be passed, as KiCad gives those a new uuid \
                 in every run. One that depends on the project's path or git state, such as one \
                 on a text that shows them, can be missing from the copy KiCad checks."
            ),
        )
    }
}

/// What KiCad tells one marker from another by: `canonicalizeExclusion` and
/// `DRC_EXCLUSION::GetSortKey` (11.0.0-rc1, `pcbnew/drc/drc_exclusion.cpp`).
fn identity(marker: &DrcMarker) -> DrcMarker {
    let mut marker = DrcMarker {
        violating_rule: String::new(),
        description: String::new(),
        severity: 0,
        excluded: false,
        ..marker.clone()
    };
    if marker.error_type() == DrcErrorType::DrcetUnconnectedItems {
        marker.layer = 0;
    }
    marker
}

/// Where a marker is, in all that can tell it from another of the same rule on
/// the same first two items.
fn place(marker: &DrcMarker) -> String {
    let position = marker.position.unwrap_or_default();
    let mut place = format!(
        "{} mm, {} mm",
        mm_text(position.x_nm),
        mm_text(position.y_nm)
    );
    if let Some(layer) = copperpour_ipc::builders::layer_name(marker.layer()) {
        place += &format!(", {layer}");
    }
    for item in marker.items.iter().skip(2) {
        place += &format!(", {}", item.value);
    }
    place
}

fn blocked(operation: &str, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons: vec![reason.clone()],
        },
        format!("{reason} Nothing was changed."),
    )
}

/// The project beside `board`, when its exclusions can be edited and the edit
/// proven.
async fn editable_project(
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board: &Path,
    operation: &str,
) -> anyhow::Result<Result<Project, CallToolResult>> {
    const WHAT: &str = "DRC exclusion change";
    if let Some(refusal) = drc::saved_board(board).open_refusal()? {
        return Ok(Err(refusal));
    }
    if let Some(refusal) = refuse_if_board_open_in_kicad(ctx, board, WHAT).await? {
        return Ok(Err(refusal));
    }
    if let Some(refusal) =
        refuse_if_project_locked_by_kicad(&board.with_extension("kicad_pro"), WHAT)
    {
        return Ok(Err(refusal));
    }
    let project = match drc_exclusions::read_project(board).await? {
        Ok(project) => project,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let kicad_cli = &ctx.config.kicad_cli;
    match api_server::version_before_kicad_11(kicad_cli).await {
        Ok(None) => {}
        Ok(Some(version)) => {
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::UnsupportedCapability {
                    capability: operation.into(),
                    kicad_version: Some(version.clone()),
                },
                format!(
                    "{operation} needs KiCad 11 or later, and '{kicad_cli}' is {version}. \
                     Nothing was changed. Change exclusions in KiCad's DRC dialog, or set \
                     kicad_cli in the Copperpour configuration to a KiCad 11 kicad-cli."
                ),
            )));
        }
        Err(error)
            if error
                .downcast_ref::<cli::CliSpawnError>()
                .is_some_and(|spawn| spawn.source.kind() == ErrorKind::NotFound) =>
        {
            let reason = format!(
                "kicad-cli was not found (configured as '{kicad_cli}'). Install KiCad 11, or set \
                 kicad_cli in the Copperpour configuration to its kicad-cli, then retry."
            );
            return Ok(Err(blocked(operation, reason)));
        }
        Err(error) => return Err(error),
    }
    // The project can be an older one: KiCad 11 rewrites it only when a setting
    // changes, and keeps entries like these when it migrates the list
    // (11.0.0-rc1, `BOARD_DESIGN_SETTINGS::migrateSchema2to3`).
    if !project.kicad_11_board {
        let reason = format!(
            "'{}' is not a board that KiCad 11 has saved, and KiCad 10 drops KiCad 11's \
             exclusions when it saves. Open the board in KiCad 11, save it and retry.",
            board.display()
        );
        return Ok(Err(blocked(operation, reason)));
    }
    Ok(Ok(project))
}

/// The files beside the project that a DRC reads, as they were read.
#[derive(PartialEq)]
struct Sources {
    board: Vec<u8>,
    rules: Option<Vec<u8>>,
}

impl Sources {
    async fn read(board: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            board: tokio::fs::read(board)
                .await
                .with_context(|| format!("could not read {}", board.display()))?,
            rules: read_if_present(&board.with_extension("kicad_dru")).await?,
        })
    }
}

/// The entry KiCad stores to exclude `finding` with `comment`, how many
/// findings like it are excluded already, and the files it checked for that.
async fn entry_from_kicad(
    kicad_cli: &str,
    board: &Path,
    project: &Project,
    finding: &Finding,
    comment: &str,
) -> anyhow::Result<Result<(Value, usize, Sources), CallToolResult>> {
    let sources = Sources::read(board).await?;
    let copy = tempfile::Builder::new()
        .prefix("copperpour-exclusion-")
        .tempdir()
        .context("create a directory for the project copy")?;
    let copied_board = copy
        .path()
        .join(board.file_name().context("board file name")?);
    let copied_project = copied_board.with_extension("kicad_pro");
    write_copy(&copied_board, &sources.board).await?;
    if let Some(rules) = &sources.rules {
        write_copy(&copied_board.with_extension("kicad_dru"), rules).await?;
    }
    let libraries = LIBRARY_CHECKS.contains(&finding.rule.as_str());
    if libraries {
        let project = with_its_directory(project)?;
        write_copy(&copied_project, project.to_string().as_bytes()).await?;
        write_copy(&copy.path().join("fp-lib-table"), LIBRARY_TABLE.as_bytes()).await?;
    } else {
        write_copy(&copied_project, project.text.as_bytes()).await?;
    }
    let parity = PARITY_CHECKS.contains(&finding.rule.as_str());
    if parity && let Some(reason) = cli::copy_schematic_hierarchy(board, copy.path())? {
        let reason = format!(
            "KiCad needs the project's schematic for this check, and it cannot be read: {reason}."
        );
        return Ok(Err(blocked(ADD, reason)));
    }

    let (sought, stored_comment) = (finding.clone(), comment.to_owned());
    let session = api_server::with_headless_board(kicad_cli, &copied_board, move |kicad, board| {
        if libraries {
            kicad.load_footprint_libraries(cli::long_timeout())?;
        }
        let result = kicad.run_drc_in(board.clone(), parity, cli::long_timeout())?;
        let (marker, excluded) = match sought.choose(&result.violations) {
            Ok(chosen) => chosen,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let exclusion = DrcExclusion {
            marker: Some(marker),
            comment: stored_comment,
        };
        kicad.replace_drc_exclusions_in(board, vec![exclusion])?;
        kicad.save_board()?;
        Ok(Ok(excluded))
    });
    let excluded = match session.await? {
        Ok(excluded) => excluded,
        Err(refusal) => return Ok(Err(refusal)),
    };

    let saved = tokio::fs::read(&copied_project)
        .await
        .context("read the project KiCad saved")?;
    let saved: Value = serde_json::from_slice(&saved).context("read the project KiCad saved")?;
    // KiCad reports a board it saved without its project as saved too.
    match saved
        .pointer(STORED)
        .and_then(Value::as_array)
        .map(|entries| &entries[..])
    {
        Some([entry])
            if !project
                .exclusions
                .iter()
                .any(|exclusion| exclusion.stored == entry["marker"]) =>
        {
            Ok(Ok((entry.clone(), excluded, sources)))
        }
        _ => anyhow::bail!("KiCad saved no exclusion for the finding"),
    }
}

async fn write_copy(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    tokio::fs::write(path, bytes)
        .await
        .with_context(|| format!("could not write {}", path.display()))
}

/// `project` for its copy, with the user's directory as `COPPERPOUR_PROJECT`
/// for [`LIBRARY_TABLE`], and as `KIPRJMOD` for the rows of the user's table.
/// KiCad looks for either name in the project's text variables before it takes
/// `KIPRJMOD` to be the directory of the project it has open (11.0.0-rc1,
/// `KIwxExpandEnvVars`), so a `KIPRJMOD` that the project sets itself stays.
fn with_its_directory(project: &Project) -> anyhow::Result<Value> {
    let path = std::path::absolute(&project.path)?;
    let directory = path.parent().context("project directory")?;
    let directory = json!(directory.display().to_string());
    let mut json = project.json.clone();
    let variables = json
        .as_object_mut()
        .context("the project is not an object")?
        .entry("text_variables")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("text_variables is not an object")?;
    variables.insert("COPPERPOUR_PROJECT".into(), directory.clone());
    variables.entry("KIPRJMOD").or_insert(directory);
    Ok(json)
}

/// The project's exclusions as stored, an empty list if it has none.
fn stored_entries(project: &mut Value) -> anyhow::Result<&mut Vec<Value>> {
    project_design_settings_mut(project)?
        .entry("drc_exclusions")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("board.design_settings.drc_exclusions is not an array")
}

/// The answer when an addition fails before it writes the project: a refusal
/// where KiCad gives the reason.
fn failure_before_the_write(board: &Path, error: &anyhow::Error) -> CallToolResult {
    if let Some(ended) = error.downcast_ref::<DrcTaskEnded>() {
        let reason = ended.message.trim_end_matches('.');
        return blocked(ADD, format!("KiCad did not finish its DRC: {reason}."));
    }
    // `SetBoardDesignRules` has KiCad validate all the project's rules.
    if let Some(status) = ApiStatusError::from_error(error)
        && is_explicit_refusal(&status.code_name)
    {
        let reason = status.message.trim_end_matches('.');
        return blocked(ADD, format!("KiCad refused {}: {reason}.", status.command));
    }
    if let Some(exit) = error.downcast_ref::<cli::CliExitError>()
        && exit.code == Some(api_server::EXIT_NOT_OPENED)
    {
        return CallToolResult::error_kind(
            ToolErrorKind::MalformedFile {
                path: board.display().to_string(),
                reason: exit.to_string(),
            },
            format!(
                "KiCad could not open '{}' ({exit}). No exclusion was added. Open the board in \
                 KiCad to see why, then retry.",
                board.display()
            ),
        );
    }
    // Its own text warns about a live board, and KiCad had only the copy.
    let cause = match error.downcast_ref::<IpcOutcomeUnknown>() {
        Some(lost) => format!("KiCad did not complete {}: {}", lost.command, lost.reason),
        None => format!("{error:#}"),
    };
    handler_error_result(format!("{cause}. The project is unchanged."))
}

/// The project file was changed, and the DRC after it did not prove the edit.
fn unproven(project: &Path, operation: &str, reason: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: operation.into(),
            path: project.display().to_string(),
            reason: reason.into(),
        },
        format!(
            "{operation} changed '{}', but the DRC after it did not prove the change: {reason} \
             Check with list_drc_exclusions before retrying.",
            project.display()
        ),
    )
}

/// What a DRC excludes now that the project file is `edited`. Without that DRC
/// the outcome is uncertain, since the file has changed.
pub(super) async fn observe_edited(
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board: &Path,
    edited: &Project,
    operation: &str,
) -> Result<Observed, CallToolResult> {
    let reason = match drc_exclusions::observe(ctx, board).await {
        Ok(Ok(observed)) if observed.project.json == edited.json => return Ok(observed),
        Ok(Ok(_)) => "the project file was changed again before it.".to_owned(),
        Ok(Err(refusal)) => match refusal.content.first() {
            Some(ToolContent::Text { text }) => serde_json::from_str::<Value>(text)
                .ok()
                .and_then(|body| Some(body["message"].as_str()?.to_owned()))
                .unwrap_or_else(|| text.clone()),
            _ => "it was refused.".to_owned(),
        },
        Err(error) => format!("{error:#}."),
    };
    Err(unproven(&edited.path, operation, &reason))
}

async fn handle_add_drc_exclusion(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let finding = match Finding::read(args) {
        Ok(finding) => finding,
        Err(refusal) => return Ok(refusal),
    };
    let comment = match require_str(args, "comment") {
        Ok(comment) if comment.trim().is_empty() => {
            return Ok(invalid_arg(
                "comment",
                "must say why the finding is accepted; ask the user",
            ));
        }
        Ok(comment) => comment,
        Err(refusal) => return Ok(refusal),
    };
    let mut project = match editable_project(ctx, &board, ADD).await? {
        Ok(project) => project,
        Err(refusal) => return Ok(refusal),
    };
    let kicad_cli = &ctx.config.kicad_cli;
    let (entry, excluded_before, sources) =
        match entry_from_kicad(kicad_cli, &board, &project, &finding, comment).await {
            Ok(Ok(entry)) => entry,
            Ok(Err(refusal)) => return Ok(refusal),
            Err(error) => return Ok(failure_before_the_write(&board, &error)),
        };

    let unchanged = Sources::read(&board).await.is_ok_and(|now| now == sources);
    if !unchanged {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![
                    board.display().to_string(),
                    board.with_extension("kicad_dru").display().to_string(),
                ],
            },
            "The board or its custom rules changed while KiCad checked a copy. No exclusion was \
             added. Retry when they are stable.",
        ));
    }
    stored_entries(&mut project.json)?.push(entry.clone());
    if let Some(refusal) =
        write_project_if_unchanged(&project.path, ADD, &project.text, &project.json)?
    {
        return Ok(refusal);
    }

    let observed = match observe_edited(ctx, &board, &project, ADD).await {
        Ok(observed) => observed,
        Err(uncertain) => return Ok(uncertain),
    };
    let excluded: Vec<&DrcViolation> = observed
        .report
        .all()
        .filter(|reported| finding.is_reported(reported))
        .collect();
    let added = excluded
        .iter()
        .find(|reported| reported.exclusion_comment.as_deref() == Some(comment));
    let Some(added) = added.filter(|_| excluded.len() == excluded_before + 1) else {
        return Ok(unproven(
            &project.path,
            ADD,
            "it does not report this finding, and no other, as newly excluded.",
        ));
    };
    let mut body = json!({
        "board": board,
        "project": project.path,
        "exclusion": entry["marker"],
        "comment": added.exclusion_comment,
        "excluded_finding": excluded_finding_json(added),
    });
    observed.provenance(&mut body, ctx, &board);
    Ok(CallToolResult::json(&body))
}

async fn handle_remove_drc_exclusion(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let mut project = match editable_project(ctx, &board, REMOVE).await? {
        Ok(project) => project,
        Err(refusal) => return Ok(refusal),
    };
    let (removed, kept): (Vec<_>, Vec<_>) = project
        .exclusions
        .iter()
        .enumerate()
        .partition(|(_, exclusion)| exclusion.stored == args["exclusion"]);
    let Some((_, removed)) = removed.first() else {
        let reason = "the project stores no such exclusion";
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: project.path.display().to_string(),
                reason: reason.into(),
            },
            format!(
                "Nothing was removed: {reason}. Pass `exclusion` as list_drc_exclusions \
                 returns it now."
            ),
        ));
    };
    let entries = stored_entries(&mut project.json)?;
    *entries = kept
        .iter()
        .map(|&(index, _)| entries[index].take())
        .collect();
    if let Some(refusal) =
        write_project_if_unchanged(&project.path, REMOVE, &project.text, &project.json)?
    {
        return Ok(refusal);
    }

    let observed = match observe_edited(ctx, &board, &project, REMOVE).await {
        Ok(observed) => observed,
        Err(uncertain) => return Ok(uncertain),
    };
    let still_excluded: Vec<&DrcViolation> = observed
        .report
        .all()
        .filter(|finding| removed.can_be(finding))
        .collect();
    let explained = |finding: &&DrcViolation| {
        observed.rules_exclude
            || observed
                .project
                .exclusions
                .iter()
                .any(|exclusion| exclusion.can_be(finding))
    };
    if !still_excluded.iter().all(explained) {
        return Ok(unproven(
            &project.path,
            REMOVE,
            "it still excludes the finding.",
        ));
    }
    let mut body = json!({
        "board": board,
        "project": project.path,
        "exclusion": removed.stored,
        "comment": removed.comment,
        "still_excluded_findings": still_excluded
            .into_iter()
            .map(excluded_finding_json)
            .collect::<Vec<_>>(),
    });
    observed.provenance(&mut body, ctx, &board);
    Ok(CallToolResult::json(&body))
}
