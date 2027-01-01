//! One ordering and source-evidence contract for both CLI DRC surfaces.

use super::{
    BoardBinding, BoundedList, ToolContext, board_source, cli, drc_live, get_path, invalid_arg,
    ipc_target_error_result, response_limit, with_bound_board_ipc_classified,
};
use crate::hex::sha256_hex;
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::outcome::{self, OutcomeStatus};
use crate::tools::cli_refusal::{CliInput, output_folder_refusal, output_io_reason};
use anyhow::Context;
use copperpour_ipc::{
    IpcFailure, client::KiCadIpcClient, proto::kiapi::common::types::DocumentSpecifier,
};
use copperpour_sexp::SexpError;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::Duration,
};

const READY_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(60)
};
const DRC_CATEGORIES: usize = 3;
const KICAD_ERROR_LIMIT: usize = 199;
const KICAD_EXTENDED_ERROR_LIMIT: usize = 499;

pub(crate) enum DrcPresentation {
    RuleSummary,
    ViolationList,
}

/// [`write_report_blocking`] off the async runtime.
pub async fn write_report(output: &str, contents: &str) -> anyhow::Result<()> {
    let path = std::path::PathBuf::from(output);
    let contents = contents.to_string();
    tokio::task::spawn_blocking(move || write_report_blocking(&path, &contents)).await?
}

/// Publish by sibling-file replacement, never by truncating a destination inode.
/// This also preserves the source board if an output path is a distinct hard link.
///
/// Called directly by a caller already off the async runtime, as an IPC
/// closure is.
pub fn write_report_blocking(path: &Path, contents: &str) -> anyhow::Result<()> {
    create_report_parent(path)?;
    copperpour_sexp::writer::write_atomic(path, contents)
        .with_context(|| format!("could not write report to {}", path.display()))
}

struct ReportWriteFailure {
    error: anyhow::Error,
    replacement_possible: bool,
}

pub(super) fn create_report_parent(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create report directory {}", parent.display()))?;
    }
    Ok(())
}

/// Whether `output` plainly cannot take a report: it is one of `sources`, a
/// directory, or under something that is not a directory. Checked before any
/// work starts; a write that fails later still has to report the work done.
pub fn output_is_unusable(output: &Path, sources: &[&Path]) -> bool {
    let aliases = |source: &Path| match (output.canonicalize(), source.canonicalize()) {
        (Ok(output), Ok(source)) => output == source,
        _ => output == source,
    };
    sources.iter().any(|source| aliases(source))
        || output.is_dir()
        || output.ancestors().skip(1).any(Path::is_file)
}

// Canonicalize the nearest existing ancestor. Missing suffix entries must be
// ordinary names, so creating parent directories cannot resolve a hidden `..`
// or follow a dangling link.
fn resolve_report_path(mut path: &Path) -> std::io::Result<Option<PathBuf>> {
    use std::io::ErrorKind;
    let mut missing = Vec::new();
    loop {
        match path.canonicalize() {
            Ok(mut resolved) => {
                resolved.extend(missing.into_iter().rev());
                return Ok(Some(resolved));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                match std::fs::symlink_metadata(path) {
                    Ok(_) => return Ok(None),
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                let Some(name) = path.file_name() else {
                    return Ok(None);
                };
                missing.push(name);
                path = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::InvalidInput | ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
}

fn intersects_input(output: &Path, input: &Path) -> bool {
    output.ancestors().any(|ancestor| {
        ancestor == input
            || cfg!(any(windows, target_os = "macos"))
                && ancestor.as_os_str().eq_ignore_ascii_case(input.as_os_str())
    })
}

// KiCad can load a child sheet under a nonstandard extension. Protect the
// schematic formats by name and by header before replacing an existing file.
fn schematic_destination(path: &Path) -> std::io::Result<bool> {
    if path.ancestors().any(|entry| {
        entry.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("kicad_sch") || ext.eq_ignore_ascii_case("sch")
        })
    }) {
        return Ok(true);
    }
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => return Ok(false),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    let file = std::fs::File::open(path)?;
    let full_size = file.metadata()?.len();
    let mut reader = BufReader::new(file);
    let prefix = reader.fill_buf()?;
    let complete = prefix.len() as u64 >= full_size;
    let prefix = prefix.strip_prefix(b"\xef\xbb\xbf").unwrap_or(prefix);
    let mut after_open = false;
    for line in prefix.split(|byte| *byte == b'\n') {
        let line = line.trim_ascii_start();
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let token = if after_open {
            line
        } else if let Some(after_paren) = line.strip_prefix(b"(") {
            after_open = true;
            after_paren.trim_ascii_start()
        } else {
            let header = b"EESchema Schematic File Version";
            return Ok(line.starts_with(header) || !complete && header.starts_with(line));
        };
        if !token.is_empty() {
            return Ok(
                token.starts_with(b"kicad_sch") || !complete && b"kicad_sch".starts_with(token)
            );
        }
    }
    // The header can follow long whitespace or comment lines. Do not
    // overwrite a file whose first tokens could not be determined.
    Ok(!complete)
}

/// Whether a report at `output` leaves `board`, its same-stem project,
/// custom-rules and schematic files, and every schematic in place: the check
/// `run_drc` makes before it starts.
pub fn report_destination_is_safe(output: &Path, board: &Path) -> std::io::Result<bool> {
    Ok(ReportDestination::new(output, board)?.is_some())
}

struct ReportDestination {
    path: PathBuf,
    resolved: PathBuf,
    inputs: [PathBuf; 5],
}

impl ReportDestination {
    fn new(path: &Path, board: &Path) -> std::io::Result<Option<Self>> {
        let Some(resolved) = resolve_report_path(path)? else {
            return Ok(None);
        };
        let destination = Self {
            path: path.to_path_buf(),
            resolved,
            inputs: [
                board.to_path_buf(),
                board.with_extension("kicad_pro"),
                board.with_extension("kicad_dru"),
                board.with_extension("kicad_sch"),
                board.with_extension("sch"),
            ],
        };
        Ok(destination.is_safe()?.then_some(destination))
    }

    fn is_safe(&self) -> std::io::Result<bool> {
        Ok(!output_is_unusable(&self.path, &[])
            && !schematic_destination(&self.path)?
            && !schematic_destination(&self.resolved)?
            && self.excludes_inputs()?)
    }

    fn excludes_inputs(&self) -> std::io::Result<bool> {
        for input in &self.inputs {
            // An unresolvable input (for example a dangling link) cannot
            // prove that publication would leave it untouched.
            // An error here is about the input: it must not read as one about
            // `output`.
            let resolved = resolve_report_path(input).map_err(|error| {
                std::io::Error::other(format!(
                    "could not resolve DRC input {}: {error}",
                    input.display()
                ))
            })?;
            if intersects_input(&self.path, input)
                || resolved.is_none_or(|resolved| intersects_input(&self.resolved, &resolved))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn check(&self) -> Result<(), SexpError> {
        if resolve_report_path(&self.path)?.as_ref() == Some(&self.resolved) && self.is_safe()? {
            Ok(())
        } else {
            Err(SexpError::Conflict {
                path: self.path.clone(),
            })
        }
    }

    fn publish(&self, contents: &str) -> Result<(), ReportWriteFailure> {
        let before_replace = |error| ReportWriteFailure {
            error,
            replacement_possible: false,
        };
        self.check().map_err(|error| before_replace(error.into()))?;
        create_report_parent(&self.path).map_err(before_replace)?;
        copperpour_sexp::writer::write_atomic_tracking_replace(&self.path, contents, || {
            self.check()
        })
        .map_err(|(error, replaced)| ReportWriteFailure {
            error: anyhow::Error::new(error)
                .context(format!("could not write report to {}", self.path.display())),
            replacement_possible: replaced,
        })
    }
}

pub(crate) struct DrcSourceEvidence {
    source: &'static str,
    live_board_synced: bool,
    zones_refilled: bool,
    zone_refill_source: Option<&'static str>,
}

impl DrcSourceEvidence {
    pub(crate) fn provenance(
        &self,
        body: &mut Value,
        ctx: &ToolContext,
        board: &Path,
        snapshot: &[u8],
        parity_checked: bool,
    ) {
        let mut evidence = if self.live_board_synced {
            json!({
                "board_state": board_source::FROM_SAVED_BOARD,
                "excludes_unsaved_editor_state": true,
                "reason": "live_board_saved_for_drc",
                "detail": "Copperpour saved the exact live board and verified its persisted snapshot before CLI DRC. Edits outside that save are excluded.",
            })
        } else {
            board_source::saved_snapshot_evidence(ctx, board)
        };
        evidence["board"] = json!(board);
        evidence["board_sha256"] = json!(sha256_hex(snapshot));
        // Keep the original synchronized report-failure receipt fields.
        evidence["source"] = json!(self.source);
        evidence["live_board_synced"] = json!(self.live_board_synced);
        evidence["zones_refilled"] = json!(self.zones_refilled);
        evidence["zone_refill_source"] = json!(self.zone_refill_source);
        let mut sources =
            json!({ "board": board_source::FROM_SAVED_BOARD, "drc": board_source::FROM_KICAD_CLI });
        if parity_checked {
            sources["schematic"] = json!(board_source::FROM_SAVED_SCHEMATIC);
            let root = cli::parity_root_schematic(board);
            evidence["schematic"] = board_source::saved_schematic_domain_evidence(&root);
            evidence["schematic"]["root"] = json!(root);
        }
        board_source::provenance(body, sources, evidence);
    }
}

/// The evidence of a `live_board` check, which saves and refills nothing.
const LIVE_EVIDENCE: DrcSourceEvidence = DrcSourceEvidence {
    source: board_source::FROM_IPC,
    live_board_synced: false,
    zones_refilled: false,
    zone_refill_source: None,
};

/// Where the answer of a `live_board` check comes from. KiCad reads the custom
/// rules from their file for each DRC (11.0.0-rc1, `DRC_TASK::Run`).
fn live_provenance(body: &mut Value, board: &Path) {
    let mut sources = json!({
        "board": board_source::FROM_IPC,
        "drc": board_source::FROM_IPC,
    });
    if super::verification::sibling_custom_rules_path(board).is_file() {
        sources["custom_rules"] = json!(board_source::FROM_CUSTOM_RULES_FILE);
    }
    let mut evidence = board_source::live_evidence();
    evidence["board"] = json!(board);
    for field in ["source", "live_board_synced", "zones_refilled"] {
        evidence[field] = body[field].clone();
    }
    board_source::provenance(body, sources, evidence);
}

pub(crate) fn drc_finding_json(v: &cli::DrcViolation) -> Value {
    json!({
        "severity": v.severity,
        "rule": v.rule,
        "description": v.description,
        "pos": v.pos.as_ref().map(|p| json!({ "x": p.x, "y": p.y })),
        "items": v.items
    })
}

pub(crate) fn ignored_check_keys(report: &cli::DrcReport) -> Option<Vec<&str>> {
    report
        .ignored_checks
        .as_ref()
        .map(|checks| checks.iter().map(|check| check.key.as_str()).collect())
}

/// How many violations of one check KiCad's DRC keeps in a run: 499 of
/// `clearance` and of `unconnected_items`, 199 of any other
/// (`EXTENDED_ERROR_LIMIT` and `ERROR_LIMIT` in `pcbnew/drc/drc_engine.cpp`).
/// KiCad keeps the limit by error code, and its report names each code by its
/// own settings key, the `type` read as `rule`.
fn kicad_rule_limit(rule: &str) -> usize {
    match rule {
        "clearance" | "unconnected_items" => KICAD_EXTENDED_ERROR_LIMIT,
        _ => KICAD_ERROR_LIMIT,
    }
}

/// The rules whose count in the report reached KiCad's limit, with that
/// count, which is then a floor: KiCad 10.0.6 and later record no more of a
/// rule once it reaches the limit, and earlier KiCad can record past it, so a
/// count over the limit is named too.
pub(crate) fn rules_at_kicad_limit(report: &cli::DrcReport) -> BTreeMap<&str, usize> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for finding in report.all() {
        *counts.entry(finding.rule.as_str()).or_default() += 1;
    }
    counts.retain(|rule, count| *count >= kicad_rule_limit(rule));
    counts
}

/// The `drc` summary of `validate_for_manufacturing` and `run_design_review`.
/// `ignored_checks` reads as in `run_drc`: an ignored check is the board's
/// configuration, so it does not change their verdicts.
pub fn readiness_summary(report: &cli::DrcReport) -> Value {
    json!({
        "errors": report.error_count(),
        "design_rule_violations": report.violations.len(),
        "unconnected_items": report.unconnected_items.as_ref().map(Vec::len),
        "schematic_parity": report.schematic_parity.as_ref().map(Vec::len),
        "ignored_checks": ignored_check_keys(report),
        "ignored_checks_diagnostic": report.ignored_checks_diagnostic,
    })
}

fn failed_drc(result: CallToolResult, board: &Path, requested: usize) -> CallToolResult {
    let (status, retry) = match crate::mcp::error::extract_error_kind(&result).as_deref() {
        Some("mutation_outcome_uncertain" | "ipc_outcome_unknown") => {
            (OutcomeStatus::Uncertain, outcome::inspect_before_retry())
        }
        Some("ipc_batch_recovered") => (OutcomeStatus::Failed, outcome::inspect_before_retry()),
        _ => (OutcomeStatus::Failed, outcome::retry_whole_request()),
    };
    outcome::attach(
        result,
        outcome::summary(
            status,
            board.display().to_string(),
            board_source::FROM_UNAVAILABLE,
            requested,
            0,
            requested,
            Some(retry),
        ),
    )
}

pub(super) fn handler_error(error: &anyhow::Error) -> CallToolResult {
    // Keep the error kind that dispatch returned for these existing failures.
    let reason = format!("{error:#}");
    CallToolResult::error_kind(
        ToolErrorKind::HandlerError {
            reason: reason.clone(),
        },
        format!("Tool error: {reason}"),
    )
}

/// The saved board as kicad-cli's input.
pub(super) fn saved_board(board: &Path) -> CliInput<'_> {
    CliInput {
        path: board,
        field: "board",
        operation: "saved_file_drc",
    }
}

/// The refusal for a `board` that cannot be opened, when that is why a step
/// failed.
fn board_refusal(board: &Path) -> Option<CallToolResult> {
    saved_board(board).open_refusal().ok().flatten()
}

fn unsafe_destination() -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: "output".into(),
            reason: "destination overlaps a DRC input, is a directory, or the destination or an input cannot be resolved safely".into(),
        },
        "Choose a writable report file path. No refill, save or CLI DRC was started.",
    )
}

fn report_write_failure(
    body: &Value,
    board: &Path,
    output: &str,
    failure: &ReportWriteFailure,
    live: bool,
) -> CallToolResult {
    let error = &failure.error;
    let editor_lock = error.chain().find_map(super::kicad_editor_lock);
    let check = if live { "Live DRC" } else { "CLI DRC" };
    let publication = if failure.replacement_possible {
        "unverified"
    } else {
        "refused"
    };
    let result = if failure.replacement_possible {
        let recovery = if live {
            "Inspect the output, then repeat the live check if it does not hold this report."
        } else {
            "Inspect the output before retrying; do not repeat live refill or save to recover the report."
        };
        CallToolResult::error_kind(
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "publish_drc_report".into(),
                path: output.into(),
                reason: format!("{error:#}"),
            },
            format!("{check} completed, but report publication could not be verified. {recovery}"),
        )
    } else if let Some(lock) = editor_lock {
        crate::mcp::handler::editor_lock_result(&lock, "publish_drc_report")
    } else if error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<SexpError>(),
            Some(SexpError::Conflict { .. })
        )
    }) {
        CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![output.into()],
            },
            "The DRC report destination changed or overlaps a DRC input. No report was published. Choose a safe output path; do not repeat live refill or save to recover the report.",
        )
    } else if let Some(reason) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>())
        .and_then(|io| output_io_reason(Path::new(output), io))
    {
        let completed = if body["live_board_synced"] == true {
            "Board synchronization and CLI DRC completed".to_owned()
        } else {
            format!("{check} completed")
        };
        CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "output".into(),
                reason: reason.clone(),
            },
            format!(
                "{completed}, but the report was not published: {reason} Do not repeat live refill or save to recover the report."
            ),
        )
    } else if body["live_board_synced"] == true {
        CallToolResult::error_kind(
            ToolErrorKind::HandlerError {
                reason: format!("could not write DRC report to {output}: {error:#}"),
            },
            "Board synchronization and CLI DRC completed, but optional report publication failed. Do not repeat refill/save blindly; correct the output destination and recover the report from the already-saved board.",
        )
    } else {
        handler_error(error)
    };
    outcome::extend(
        result,
        json!({
            "board": board,
            "sources": body["sources"],
            "source_evidence": body["source_evidence"],
            "categories_not_reported": body["categories_not_reported"],
            "creepage_skipped": body["creepage_skipped"],
            "ownership_diagnostic": body["ownership_diagnostic"],
            "ignored_checks_diagnostic": body["ignored_checks_diagnostic"],
            "schematic_parity_diagnostic": body["schematic_parity_diagnostic"],
            "custom_rules_diagnostic": body["custom_rules_diagnostic"],
            "report_publication": publication,
            "outcome": body["outcome"],
        }),
    )
}

/// The alternate form of an `anyhow::Error` is its whole chain; the plain one
/// is only the outermost context, without the cause.
fn uncertain(board: &Path, operation: &str, reason: impl std::fmt::Display) -> CallToolResult {
    let reason = format!("{reason:#}");
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: operation.into(),
            path: board.display().to_string(),
            reason: reason.clone(),
        },
        format!(
            "{operation}: {reason}. The operation was not accepted as verified. Inspect the requested board in KiCad and its saved file before retrying; do not repeat possibly applied work blindly."
        ),
    )
}

/// The receipt describes the verified save before the CLI, not an accepted
/// DRC result or the bytes currently on disk.
fn uncertain_after_save(
    board: &Path,
    operation: &str,
    reason: impl std::fmt::Display,
    snapshot: &[u8],
    refilled: bool,
) -> CallToolResult {
    outcome::extend(
        uncertain(board, operation, reason),
        json!({
            "last_verified_save": {
                "board": board,
                "board_sha256": sha256_hex(snapshot),
                "zones_refilled": refilled,
            },
            "recovery": "Inspect the board and compare its saved bytes to last_verified_save.board_sha256. If they match, run saved-file DRC for a new check against the current project files. If they differ, reconcile the editor and saved file first.",
        }),
    )
}

/// A pending commit blocked the first command, or KiCad refused it as unready.
fn initial_refusal(operation: &str, error: &anyhow::Error) -> Option<CallToolResult> {
    if error.is::<copperpour_ipc::client::CommitBlocked>() {
        return Some(crate::tools::ipc_uncertain_result(&format!("{error:#}")));
    }
    let status = copperpour_ipc::client::ApiStatusError::refused_before_any_change(error)?;
    Some(crate::tools::ipc_unready_result(
        operation,
        &status.code_name,
        &status.message,
    ))
}

fn classify_sync_failure(board: &Path, refill: bool, error: anyhow::Error) -> CallToolResult {
    if !refill && let Some(refused) = initial_refusal("synchronize_drc_source", &error) {
        return refused;
    }
    // A save that timed out at the per-endpoint commit gate was never sent.
    // Report a plain command error when no zone refill ran beforehand; keep
    // `mutation_outcome_uncertain` when a refill may already have been queued.
    if !refill && copperpour_ipc::is_commit_gate_timeout(&error) {
        return handler_error(&error);
    }
    let result = uncertain(board, "synchronize_drc_source", error);
    if refill {
        outcome::extend(result, json!({"zone_refill_requested": true}))
    } else {
        result
    }
}

/// `action` is what could not be done with the board, and `outcome` what that
/// means for the DRC.
pub(super) fn target_failure(
    operation: &str,
    action: &str,
    outcome: &str,
    failure: IpcFailure,
) -> CallToolResult {
    if let Some((status, message)) = crate::tools::unready_status(&failure) {
        return crate::tools::ipc_unready_result(operation, status, message);
    }
    match failure {
        IpcFailure::Target { error, .. } => ipc_target_error_result(&error),
        IpcFailure::Uncertain(message) => crate::tools::ipc_uncertain_result(&message),
        IpcFailure::Recovered(message) => crate::tools::ipc_recovered_result(&message),
        other => {
            let recovery = crate::tools::ipc_recovery::for_ipc_failure(&other);
            CallToolResult::error_kind_with_recovery(
                ToolErrorKind::EditorUnavailable {
                    editor: "pcb".into(),
                    reason: other.to_string(),
                },
                format!("Cannot {action} the requested board: {other}. {outcome}."),
                recovery,
            )
        }
    }
}

#[derive(Default, serde::Serialize)]
struct DrcRuleCounts {
    errors: usize,
    warnings: usize,
}

fn drc_rules_filter(args: &Value) -> Result<Option<BTreeSet<String>>, CallToolResult> {
    let Some(value) = args.get("rules") else {
        return Ok(None);
    };
    let Some(values) = value.as_array() else {
        return Err(invalid_arg(
            "rules",
            "expected an array of exact rule-name strings",
        ));
    };
    let mut rules = BTreeSet::new();
    for (index, value) in values.iter().enumerate() {
        let Some(name) = value.as_str() else {
            return Err(invalid_arg(
                &format!("rules[{index}]"),
                "expected a rule-name string",
            ));
        };
        rules.insert(name.to_owned());
    }
    Ok(Some(rules))
}

/// Shared execution, reporting and recovery. The wrappers only select how
/// to present findings; that choice does not affect what KiCad checks.
pub(crate) async fn serve(
    ctx: &ToolContext,
    args: &Value,
    presentation: DrcPresentation,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let output = args["output"].as_str();
    let requested = DRC_CATEGORIES + usize::from(output.is_some());
    let failed = |result| failed_drc(result, &board, requested);
    let limit = match response_limit(args, 50) {
        Ok(limit) => limit,
        Err(error) => return Ok(failed(error)),
    };
    let rules_filter = if matches!(presentation, DrcPresentation::RuleSummary) {
        match drc_rules_filter(args) {
            Ok(rules) => rules,
            Err(error) => return Ok(failed(error)),
        }
    } else {
        None
    };
    let destination = if let Some(output) = output {
        match ReportDestination::new(Path::new(output), &board) {
            Ok(Some(destination)) => Some(destination),
            Ok(None) => {
                let refusal = board_refusal(&board);
                return Ok(failed(refusal.unwrap_or_else(unsafe_destination)));
            }
            Err(error) => {
                let refusal = board_refusal(&board).or_else(|| {
                    let reason = output_io_reason(Path::new(output), &error)?;
                    let message = format!("{reason} No refill, save or CLI DRC was started.");
                    Some(CallToolResult::error_kind(
                        ToolErrorKind::InvalidArgument {
                            field: "output".into(),
                            reason,
                        },
                        message,
                    ))
                });
                return Ok(failed(refusal.unwrap_or_else(|| {
                    handler_error(
                        &anyhow::Error::new(error)
                            .context(format!("could not resolve DRC report destination {output}")),
                    )
                })));
            }
        }
    } else {
        None
    };
    if let Some(output) = output {
        let nothing_done = "No refill, save or CLI DRC was started.";
        match output_folder_refusal("output", Path::new(output), nothing_done) {
            Ok(None) => {}
            Ok(Some(refusal)) => return Ok(failed(refusal)),
            Err(error) => return Ok(failed(handler_error(&error))),
        }
    }
    let live = match bool_option(args, "live_board") {
        Ok(live) => live,
        Err(error) => return Ok(failed(error)),
    };
    // Read before the run, so that an edit of the file during it cannot hide
    // what the run was given.
    let rules =
        (!live).then(|| std::fs::read(super::verification::sibling_custom_rules_path(&board)));
    let checked = if live {
        let checked = drc_live::check(ctx, &board, args).await;
        checked.map(|checked| checked.map(|report| (report, LIVE_EVIDENCE, None)))
    } else {
        let checked = run_check(ctx, &board, args, false).await;
        checked.map(|checked| {
            checked.map(|(report, evidence, snapshot)| (report, evidence, Some(snapshot)))
        })
    };
    let (report, evidence, saved_snapshot) = match checked {
        Ok(Ok(checked)) => checked,
        Ok(Err(error)) => return Ok(failed(error)),
        Err(error) => return Ok(failed(handler_error(&error))),
    };
    let custom_rules_diagnostic = match rules {
        Some(rules) => {
            super::custom_rules::rules_not_loaded(
                &ctx.config.kicad_cli,
                &board,
                rules,
                report.creepage_skipped,
            )
            .await
        }
        None => None,
    };
    let missing = report.missing_categories();
    let incomplete_check_categories = missing.len() + usize::from(report.creepage_skipped);
    let ownership_unavailable = report.ownership_diagnostic.is_some();
    let ignored_checks_unavailable = report.ignored_checks_diagnostic.is_some();
    let parity_checked = report.schematic_parity.is_some();
    let mut body = json!({
        "source": evidence.source,
        "live_board_synced": evidence.live_board_synced,
        "zones_refilled": evidence.zones_refilled,
        "zone_refill_source": evidence.zone_refill_source,
        "creepage_skipped": report.creepage_skipped,
        "design_rule_violations": report.violations.len(),
        // Null means the category was not checked, rather than a checked zero.
        "unconnected_items": report.unconnected_items.as_ref().map(Vec::len),
        "schematic_parity": report.schematic_parity.as_ref().map(Vec::len),
        "rules_at_kicad_limit": rules_at_kicad_limit(&report),
        "categories_not_reported": missing,
        "schematic_parity_diagnostic": report.schematic_parity_diagnostic,
        "ownership_diagnostic": report.ownership_diagnostic,
        "ignored_checks_diagnostic": report.ignored_checks_diagnostic,
        "ignored_checks": ignored_check_keys(&report),
        "custom_rules_diagnostic": custom_rules_diagnostic,
    });
    match &saved_snapshot {
        Some(snapshot) => evidence.provenance(&mut body, ctx, &board, snapshot, parity_checked),
        None => live_provenance(&mut body, &board),
    }
    let publication_error = if let Some(destination) = destination {
        async {
            let serialization_error = |error: serde_json::Error| ReportWriteFailure {
                error: error.into(),
                replacement_possible: false,
            };
            let mut published = serde_json::to_value(&report).map_err(serialization_error)?;
            published["sources"] = body["sources"].clone();
            if let Some(diagnostic) = &custom_rules_diagnostic {
                published["custom_rules_diagnostic"] = json!(diagnostic);
            }
            published["source_evidence"] = body["source_evidence"].clone();
            let contents = serde_json::to_string_pretty(&published).map_err(serialization_error)?;
            tokio::task::spawn_blocking(move || destination.publish(&contents))
                .await
                .map_err(|error| ReportWriteFailure {
                    error: error.into(),
                    replacement_possible: true,
                })?
        }
        .await
        .err()
    } else {
        None
    };
    let incomplete = incomplete_check_categories + usize::from(publication_error.is_some());
    body["outcome"] = outcome::summary(
        if incomplete == 0
            && !ownership_unavailable
            && !ignored_checks_unavailable
            && custom_rules_diagnostic.is_none()
        {
            OutcomeStatus::Complete
        } else {
            OutcomeStatus::Partial
        },
        board.display().to_string(),
        evidence.source,
        requested,
        requested - incomplete,
        incomplete,
        publication_error.as_ref().map(|failure| {
            let inspect = failure.replacement_possible || evidence.live_board_synced;
            json!({
                "safe": !inspect,
                "scope": if inspect { "inspect_target" } else { "whole_request" },
                "instruction": if failure.replacement_possible && live {
                    "Inspect the output first; publication may have reached disk. If it does not hold this report, repeat the live check."
                } else if failure.replacement_possible {
                    "Inspect the output first; publication may have reached disk. Use saved-file DRC for a new check against the current project files."
                } else if live {
                    "Correct the output destination and repeat the live check."
                } else {
                    "Correct the output destination. Use saved-file DRC for a new check against the current project files; do not repeat live refill/save to recover a report."
                },
            })
        }),
    );
    if let (Some(output), Some(error)) = (output, publication_error) {
        return Ok(report_write_failure(&body, &board, output, &error, live));
    }

    let severity_filter = args["severity"].as_str().unwrap_or("warning");
    let min_rank = crate::tools::severity_rank(severity_filter);
    let filtered: Vec<_> = report
        .all()
        .filter(|finding| crate::tools::severity_rank(&finding.severity) >= min_rank)
        .filter(|finding| {
            rules_filter
                .as_ref()
                .is_none_or(|rules| rules.contains(finding.rule.as_str()))
        })
        .collect();
    let bounded = BoundedList::new(&filtered, limit);
    body["filtered_count"] = json!(filtered.len());
    body["severity_filter"] = json!(severity_filter);
    body["shown"] = json!(bounded.shown);
    body["truncated"] = json!(bounded.truncated);
    body["violations"] = json!(
        bounded
            .items
            .iter()
            .copied()
            .map(drc_finding_json)
            .collect::<Vec<_>>()
    );
    match presentation {
        DrcPresentation::RuleSummary => {
            body["total_violations"] = json!(report.all().count());
            body["rules_filter"] = json!(rules_filter);
            // Aggregate the complete selected set, never the displayed prefix.
            let mut by_rule: BTreeMap<&str, DrcRuleCounts> = BTreeMap::new();
            let mut errors = 0;
            let mut warnings = 0;
            for finding in filtered {
                let counts = by_rule.entry(finding.rule.as_str()).or_default();
                match finding.severity.as_str() {
                    "error" => {
                        counts.errors += 1;
                        errors += 1;
                    }
                    "warning" => {
                        counts.warnings += 1;
                        warnings += 1;
                    }
                    _ => {}
                }
            }
            body["by_rule"] = json!(by_rule);
            body["errors"] = json!(errors);
            body["warnings"] = json!(warnings);
        }
        DrcPresentation::ViolationList => body["total"] = json!(report.all().count()),
    }
    Ok(CallToolResult::json(&body))
}

async fn read_snapshot(board: &Path) -> std::io::Result<Vec<u8>> {
    if !tokio::fs::metadata(board).await?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "DRC requires a regular board file",
        ));
    }
    tokio::fs::read(board).await
}

/// Request fill-all on the bound document and wait for KiCad to accept reads.
/// Readiness is not an acknowledgment that the queued fill finished.
pub(crate) fn request_refill_and_wait(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
) -> anyhow::Result<()> {
    client.refill_zones_in(document)?;
    client.wait_for_board_ready(READY_TIMEOUT)
}

/// Request a live refill without saving or switching to another board.
pub(crate) async fn refill(
    ctx: &ToolContext,
    board: &Path,
) -> anyhow::Result<Result<(), CallToolResult>> {
    let path = board.to_path_buf();
    let result = with_bound_board_ipc_classified(ctx, board, move |client, document| {
        Ok(request_refill_and_wait(client, document).map_err(|error| {
            initial_refusal("refill_zones", &error)
                .unwrap_or_else(|| uncertain(&path, "refill_zones", error))
        }))
    })
    .await?;
    Ok(match result {
        Ok(BoardBinding::Bound(result)) => result,
        Ok(BoardBinding::Unserved { absence, message }) => {
            Err(crate::tools::ipc_unserved_result(absence, &message))
        }
        Err(error) => Err(target_failure(
            "refill_zones",
            "synchronize",
            "CLI DRC was not started",
            error,
        )),
    })
}

pub(super) fn bool_option(args: &Value, field: &str) -> Result<bool, CallToolResult> {
    match args.get(field) {
        None => Ok(false),
        Some(value) => value.as_bool().ok_or_else(|| {
            CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: field.into(),
                    reason: "must be a boolean".into(),
                },
                format!("{field} must be a boolean; no work was applied."),
            )
        }),
    }
}

/// The kicad-cli check. `excluded_only` as in [`cli::run_drc_with`].
pub(crate) async fn run_check(
    ctx: &ToolContext,
    board: &Path,
    args: &Value,
    excluded_only: bool,
) -> anyhow::Result<Result<(cli::DrcReport, DrcSourceEvidence, Vec<u8>), CallToolResult>> {
    let option = |field| bool_option(args, field);
    let (sync, refill, skip_creepage) = match (
        option("sync_live_board"),
        option("refill_zones"),
        option("skip_creepage"),
    ) {
        (Ok(sync), Ok(refill), Ok(skip)) => (sync, refill, skip),
        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => return Ok(Err(error)),
    };
    let saved_snapshot = if sync {
        let path = board.to_path_buf();
        let synchronized = with_bound_board_ipc_classified(ctx, board, move |client, document| {
            if refill && let Err(error) = client.refill_zones_in(document) {
                return Ok(Err(initial_refusal("synchronize_drc_source", &error)
                    .unwrap_or_else(|| {
                        uncertain(&path, "synchronize_drc_source", error)
                    })));
            }
            let operation = || -> anyhow::Result<String> {
                if refill {
                    client.wait_for_board_ready(READY_TIMEOUT)?;
                }
                client.save_board()?;
                verify_saved_board(client, &path)
            };
            Ok(operation().map_err(|error| classify_sync_failure(&path, refill, error)))
        })
        .await?;
        match synchronized {
            Ok(BoardBinding::Bound(Ok(snapshot))) => snapshot.into_bytes(),
            Ok(BoardBinding::Bound(Err(error))) => return Ok(Err(error)),
            Ok(BoardBinding::Unserved { absence, message }) => {
                return Ok(Err(CallToolResult::error_kind_with_recovery(
                    ToolErrorKind::EditorUnavailable {
                        editor: "pcb".into(),
                        reason: message.clone(),
                    },
                    format!(
                        "KiCad is running but {} ({message}). The board file was not modified. CLI DRC was not started.",
                        absence.observed()
                    ),
                    super::ipc_recovery::for_board_editor_absence(absence, &message),
                )));
            }
            Err(error) => {
                return Ok(Err(target_failure(
                    "synchronize_drc_source",
                    "synchronize",
                    "CLI DRC was not started",
                    error,
                )));
            }
        }
    } else {
        match read_snapshot(board).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                return board_refusal(board).map(Err).ok_or_else(|| {
                    anyhow::Error::new(error)
                        .context(format!("could not read DRC board {}", board.display()))
                });
            }
        }
    };
    // CLI refill is analysis-only. In synchronized mode the persisted IPC fill
    // is authoritative, so do not refill a second time in a different process.
    let report = match cli::run_drc_with(
        &ctx.config.kicad_cli,
        board,
        refill && !sync,
        skip_creepage,
        excluded_only,
    )
    .await
    {
        Ok(report) => report,
        Err(error) if sync => {
            return Ok(Err(uncertain_after_save(
                board,
                "drc_after_save",
                error,
                &saved_snapshot,
                refill,
            )));
        }
        Err(error) => {
            return saved_board(board)
                .cli_refusal(error.as_ref(), &ctx.config.kicad_cli)
                .map(Err)
                .ok_or(error);
        }
    };
    let source_problem = match read_snapshot(board).await {
        Ok(current) if current == saved_snapshot => None,
        Ok(_) => Some("saved PCB changed during CLI DRC".to_owned()),
        Err(error)
            if !sync
                && !matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::NotADirectory
                        | std::io::ErrorKind::InvalidInput
                ) =>
        {
            return Err(error).with_context(|| {
                format!(
                    "could not re-read DRC board {} after CLI DRC",
                    board.display()
                )
            });
        }
        Err(error) => Some(format!("could not re-read the PCB after CLI DRC: {error}")),
    };
    if let Some(reason) = source_problem {
        return Ok(Err(if sync {
            uncertain_after_save(board, "verify_drc_source", reason, &saved_snapshot, refill)
        } else {
            CallToolResult::error_kind(
                ToolErrorKind::Conflict {
                    paths: vec![board.display().to_string()],
                },
                format!(
                    "{reason}. No DRC result was accepted. Check the saved PCB and retry when it is stable."
                ),
            )
        }));
    }
    Ok(Ok((
        report,
        DrcSourceEvidence {
            source: "saved_file",
            live_board_synced: sync,
            zones_refilled: refill,
            zone_refill_source: if refill {
                Some(if sync { "ipc" } else { "kicad_cli" })
            } else {
                None
            },
        },
        saved_snapshot,
    )))
}

/// Once the board accepts requests again, prove the file KiCad saved at
/// `path` holds the board it has open, and return the file's text. KiCad's
/// in-memory snapshot formats some forms differently and stamps each
/// footprint with its file version, so the two are compared as trees.
pub fn verify_saved_board(
    client: &copperpour_ipc::KiCadIpcClient,
    path: &Path,
) -> anyhow::Result<String> {
    client.wait_for_board_ready(READY_TIMEOUT)?;
    let live = client.save_document_to_string()?;
    let saved = std::fs::read_to_string(path)?;
    let mut live_tree = copperpour_sexp::parse_sexp(&live)?;
    let mut saved_tree = copperpour_sexp::parse_sexp(&saved)?;
    normalize_snapshot_metadata(&mut live_tree);
    normalize_snapshot_metadata(&mut saved_tree);
    if live_tree != saved_tree {
        anyhow::bail!("saved PCB does not match the observed live document");
    }
    Ok(saved)
}

// IPC serializes embedded footprints with standalone library format metadata;
// SaveDocument omits that metadata in a board. Never discard geometry, models,
// connectivity, UUIDs, or arbitrary unknown fields to make a comparison pass.
fn normalize_snapshot_metadata(node: &mut copperpour_sexp::SexpNode) {
    use copperpour_sexp::SexpNode;
    let footprint = node.head() == Some("footprint");
    if let SexpNode::List(children) = node {
        if footprint {
            children.retain(|child| {
                !matches!(
                    child.head(),
                    Some("version" | "generator" | "generator_version")
                )
            });
        }
        for child in children {
            normalize_snapshot_metadata(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OLD: &str =
        include_str!("../../../copperpour-core/tests/fixtures/drc_ownership_j1.kicad_pcb");

    #[test]
    fn drc_rules_filter_distinguishes_omitted_empty_and_deduplicated_names() {
        assert_eq!(drc_rules_filter(&json!({})).unwrap(), None);
        assert_eq!(
            drc_rules_filter(&json!({"rules":[]})).unwrap(),
            Some(BTreeSet::new())
        );
        assert_eq!(
            drc_rules_filter(&json!({"rules":["z","a","z"]})).unwrap(),
            Some(BTreeSet::from(["a".into(), "z".into()]))
        );
    }

    #[test]
    fn drc_rules_filter_refuses_non_array_present_values_in_direct_calls() {
        for value in [json!(null), json!("clearance"), json!(false), json!(1)] {
            let error = drc_rules_filter(&json!({"rules":value}))
                .expect_err("malformed rule list must refuse");
            let body = body_of(&error);
            assert_eq!(body["error"]["kind"], "invalid_argument");
            assert_eq!(body["error"]["field"], "rules");
        }
    }

    #[test]
    fn drc_rules_filter_refuses_non_string_entries_in_direct_calls() {
        for value in [json!(null), json!(1), json!(false), json!({})] {
            let error = drc_rules_filter(&json!({"rules":["clearance",value]}))
                .expect_err("malformed rule name must refuse");
            let body = body_of(&error);
            assert_eq!(body["error"]["kind"], "invalid_argument");
            assert_eq!(body["error"]["field"], "rules[1]");
        }
    }

    use copperpour_tool_api::test_support::result_json as body_of;

    #[test]
    fn snapshot_normalization_only_ignores_embedded_library_metadata() {
        let mut a = copperpour_sexp::parse_sexp(OLD).unwrap();
        let mut b = a.clone();
        if let copperpour_sexp::SexpNode::List(children) = &mut b {
            let footprint = children
                .iter_mut()
                .find(|node| node.head() == Some("footprint"))
                .unwrap();
            if let copperpour_sexp::SexpNode::List(children) = footprint {
                children.push(copperpour_sexp::parse_sexp("(version 20260206)").unwrap());
            }
        }
        normalize_snapshot_metadata(&mut a);
        normalize_snapshot_metadata(&mut b);
        assert_eq!(a, b);
        if let copperpour_sexp::SexpNode::List(children) = &mut b {
            children.push(
                copperpour_sexp::parse_sexp("(unknown_content must_not_be_ignored)").unwrap(),
            );
        }
        normalize_snapshot_metadata(&mut b);
        assert_ne!(a, b);
    }

    /// Every wait for KiCad after a refill or a save says why it ended: the
    /// limit ran out while KiCad was busy, or the probe failed.
    #[tokio::test]
    async fn a_failed_readiness_wait_names_its_cause_on_every_path() {
        use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
        use copperpour_tool_api::test_support::{
            board_mock::spawn_kicad_holding_board_with_reply_override, ctx_talking_to,
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        // The command after which KiCad stops answering reads, and the call.
        let paths = [
            ("RefillZones", "refill_zones", None),
            (
                "RefillZones",
                "synchronize_drc_source",
                Some(json!({"sync_live_board": true, "refill_zones": true})),
            ),
            (
                "SaveDocument",
                "synchronize_drc_source",
                Some(json!({"sync_live_board": true})),
            ),
        ];
        let causes = [
            (
                ApiStatusCode::AsBusy,
                "board readiness could not be established: KiCad was still busy when the 200ms \
                 limit ran out: KiCad IPC error: probe answer (AS_BUSY)",
            ),
            (
                ApiStatusCode::AsBadRequest,
                "board readiness could not be established: KiCad IPC error: probe answer \
                 (AS_BAD_REQUEST)",
            ),
        ];
        for (after, operation, drc_args) in &paths {
            for (status, reason) in causes {
                let case = format!("{operation} after {after}, {status:?}");
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("clock.kicad_pcb");
                std::fs::write(&board, OLD).unwrap();
                let sent = AtomicBool::new(false);
                let after = *after;
                let server = spawn_kicad_holding_board_with_reply_override(
                    &board,
                    Vec::new(),
                    move |command| {
                        if command.type_url.ends_with(&format!(".{after}")) {
                            sent.store(true, Ordering::SeqCst);
                        }
                        (sent.load(Ordering::SeqCst) && command.type_url.ends_with(".GetItems"))
                            .then(|| ApiResponse {
                                status: Some(ApiResponseStatus {
                                    status: status as i32,
                                    error_message: "probe answer".into(),
                                }),
                                header: None,
                                message: None,
                            })
                    },
                    |_| None,
                );
                let ctx = ctx_talking_to(server.address());
                let failure = match drc_args {
                    None => refill(&ctx, &board).await.unwrap().err(),
                    Some(args) => run_check(&ctx, &board, args, false).await.unwrap().err(),
                };
                let body = body_of(&failure.unwrap_or_else(|| panic!("{case}: accepted")));
                assert_eq!(
                    body["error"]["kind"], "mutation_outcome_uncertain",
                    "{case}"
                );
                assert_eq!(body["error"]["operation"], *operation, "{case}");
                assert_eq!(body["error"]["reason"], reason, "{case}");
                let message = body["message"].as_str().unwrap();
                assert!(
                    message.starts_with(&format!("{operation}: {reason}. The operation")),
                    "{case}: {message}"
                );
            }
        }
    }

    #[test]
    fn commit_gate_timeout_before_save_is_handler_error_unless_refill_ran() {
        let board = Path::new("/tmp/test-drc-gate-timeout.kicad_pcb");
        let gate_err = || {
            anyhow::Error::new(copperpour_ipc::CommitGateTimeout {
                command: "kiapi.common.commands.SaveDocument".into(),
            })
        };

        let body = |result: &CallToolResult| -> Value {
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("expected text tool content");
            };
            serde_json::from_str(text).unwrap()
        };

        // Without refill, a pre-send gate timeout is a plain command error,
        // never `mutation_outcome_uncertain` or `editor_unavailable`.
        let no_refill = failed_drc(classify_sync_failure(board, false, gate_err()), board, 1);
        let no_refill_body = body(&no_refill);
        assert_eq!(no_refill_body["error"]["kind"], "handler_error");
        assert_eq!(no_refill_body["outcome"]["status"], "failed");
        assert_eq!(no_refill_body["outcome"]["retry"]["safe"], true);

        // With refill, a refill may already have been queued, so the outcome
        // remains `mutation_outcome_uncertain` with `zone_refill_requested`.
        let with_refill = failed_drc(classify_sync_failure(board, true, gate_err()), board, 1);
        let with_refill_body = body(&with_refill);
        assert_eq!(
            with_refill_body["error"]["kind"],
            "mutation_outcome_uncertain"
        );
        assert_eq!(with_refill_body["zone_refill_requested"], true);
        assert_eq!(with_refill_body["outcome"]["status"], "uncertain");
        assert_eq!(with_refill_body["outcome"]["retry"]["safe"], false);

        // A non-gate-timeout save error without refill stays uncertain.
        let other = failed_drc(
            classify_sync_failure(board, false, anyhow::anyhow!("save reply lost")),
            board,
            1,
        );
        let other_body = body(&other);
        assert_eq!(other_body["error"]["kind"], "mutation_outcome_uncertain");
    }
}
