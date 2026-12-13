//! One ordering and source-evidence contract for both CLI DRC surfaces.

use super::{
    board_source, cli, get_path, invalid_arg, ipc_target_error_result, response_limit,
    with_bound_board_ipc_classified, BoardBinding, BoundedList, ToolContext,
};
use crate::hex::sha256_hex;
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::outcome::{self, OutcomeStatus};
use anyhow::Context;
use copperpour_ipc::{
    client::KiCadIpcClient, gen::kiapi::common::types::DocumentSpecifier, IpcFailure,
};
use copperpour_sexp::SexpError;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::Duration,
};

const READY_TIMEOUT: Duration = Duration::from_secs(60);
const DRC_CATEGORIES: usize = 3;
const KICAD_ERROR_LIMIT: usize = 199;
const KICAD_EXTENDED_ERROR_LIMIT: usize = 499;

pub(crate) enum DrcPresentation {
    RuleSummary,
    ViolationList,
}

/// [`write_report_blocking`] off the async runtime.
pub(crate) async fn write_report(output: &str, contents: &str) -> anyhow::Result<()> {
    let path = std::path::PathBuf::from(output);
    let contents = contents.to_string();
    tokio::task::spawn_blocking(move || write_report_blocking(&path, &contents)).await?
}

/// Publish by sibling-file replacement, never by truncating a destination inode.
/// This also preserves the source board if an output path is a distinct hard link.
///
/// Called directly by a caller already off the async runtime, as an IPC
/// closure is.
pub(crate) fn write_report_blocking(path: &Path, contents: &str) -> anyhow::Result<()> {
    create_report_parent(path)?;
    copperpour_sexp::writer::write_atomic(path, contents)
        .with_context(|| format!("could not write report to {}", path.display()))
}

struct ReportWriteFailure {
    error: anyhow::Error,
    replacement_possible: bool,
}

fn create_report_parent(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create report directory {}", parent.display()))?;
    }
    Ok(())
}

/// Whether `output` plainly cannot take a report: it is one of `sources`, a
/// directory, or under something that is not a directory. Checked before any
/// work starts; a write that fails later still has to report the work done.
pub(crate) fn output_is_unusable(output: &Path, sources: &[&Path]) -> bool {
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
pub(crate) fn report_destination_is_safe(output: &Path, board: &Path) -> std::io::Result<bool> {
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
            if intersects_input(&self.path, input)
                || resolve_report_path(input)?
                    .is_none_or(|resolved| intersects_input(&self.resolved, &resolved))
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

struct DrcSourceEvidence {
    source: &'static str,
    live_board_synced: bool,
    zones_refilled: bool,
    zone_refill_source: Option<&'static str>,
}

impl DrcSourceEvidence {
    fn provenance(
        &self,
        body: &mut Value,
        ctx: &ToolContext<impl crate::tools::ContextFlavor>,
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

pub(crate) fn drc_severity_rank(severity: &str) -> u8 {
    match severity {
        "error" => 2,
        "warning" => 1,
        _ => 0,
    }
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

fn ignored_check_keys(report: &cli::DrcReport) -> Option<Vec<&str>> {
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
fn rules_at_kicad_limit(report: &cli::DrcReport) -> BTreeMap<&str, usize> {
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
pub(crate) fn readiness_summary(report: &cli::DrcReport) -> Value {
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

fn handler_error(error: &anyhow::Error) -> CallToolResult {
    // Keep the error kind that dispatch returned for these existing failures.
    let reason = format!("{error:#}");
    CallToolResult::error_kind(
        ToolErrorKind::HandlerError {
            reason: reason.clone(),
        },
        format!("Tool error: {reason}"),
    )
}

fn report_write_failure(
    body: &Value,
    board: &Path,
    output: &str,
    failure: &ReportWriteFailure,
) -> CallToolResult {
    let error = &failure.error;
    let editor_lock = error.chain().find_map(super::kicad_editor_lock);
    let publication = if failure.replacement_possible {
        "unverified"
    } else {
        "refused"
    };
    let result = if failure.replacement_possible {
        CallToolResult::error_kind(
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "publish_drc_report".into(),
                path: output.into(),
                reason: format!("{error:#}"),
            },
            "CLI DRC completed, but report publication could not be verified. Inspect the output before retrying; do not repeat live refill or save to recover the report.",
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
            ToolErrorKind::Conflict { paths: vec![output.into()] },
            "The DRC report destination changed or overlaps a DRC input. No report was published. Choose a safe output path; do not repeat live refill or save to recover the report.",
        )
    } else if body["live_board_synced"] == true {
        CallToolResult::error_kind(
            ToolErrorKind::HandlerError { reason: format!("could not write DRC report to {output}: {error:#}") },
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
            "report_publication": publication,
            "outcome": body["outcome"],
        }),
    )
}

fn uncertain(board: &Path, operation: &str, reason: impl std::fmt::Display) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: operation.into(),
            path: board.display().to_string(),
            reason: reason.to_string(),
        },
        format!("{operation}: {reason}. The operation was not accepted as verified. Inspect the requested board in KiCad and its saved file before retrying; do not repeat possibly applied work blindly."),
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

fn classify_sync_failure(board: &Path, refill: bool, error: anyhow::Error) -> CallToolResult {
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

fn target_failure(failure: IpcFailure) -> CallToolResult {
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
                format!(
                    "Cannot synchronize the requested board: {other}. CLI DRC was not started."
                ),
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
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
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
            Ok(None) => return Ok(failed(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "output".into(),
                    reason: "destination overlaps a DRC input, is a directory, or the destination or an input cannot be resolved safely".into(),
                },
                "Choose a writable report file path. No refill, save or CLI DRC was started.",
            ))),
            Err(error) => return Ok(failed(handler_error(
                &anyhow::Error::new(error).context(format!("could not resolve DRC report destination {output}")),
            ))),
        }
    } else {
        None
    };
    let (report, evidence, snapshot) = match run_check(ctx, &board, args).await {
        Ok(Ok(check)) => check,
        Ok(Err(error)) => return Ok(failed(error)),
        Err(error) => return Ok(failed(handler_error(&error))),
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
    });
    evidence.provenance(&mut body, ctx, &board, &snapshot, parity_checked);
    let publication_error = if let Some(destination) = destination {
        async {
            let serialization_error = |error: serde_json::Error| ReportWriteFailure {
                error: error.into(),
                replacement_possible: false,
            };
            let mut published = serde_json::to_value(&report).map_err(serialization_error)?;
            published["sources"] = body["sources"].clone();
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
        if incomplete == 0 && !ownership_unavailable && !ignored_checks_unavailable {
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
                "instruction": if failure.replacement_possible {
                    "Inspect the output first; publication may have reached disk. Use saved-file DRC for a new check against the current project files."
                } else {
                    "Correct the output destination. Use saved-file DRC for a new check against the current project files; do not repeat live refill/save to recover a report."
                },
            })
        }),
    );
    if let (Some(output), Some(error)) = (output, publication_error) {
        return Ok(report_write_failure(&body, &board, output, &error));
    }

    let severity_filter = args["severity"].as_str().unwrap_or("warning");
    let min_rank = drc_severity_rank(severity_filter);
    let filtered: Vec<_> = report
        .all()
        .filter(|finding| drc_severity_rank(&finding.severity) >= min_rank)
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
    body["violations"] = json!(bounded
        .items
        .iter()
        .copied()
        .map(drc_finding_json)
        .collect::<Vec<_>>());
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
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board: &Path,
) -> anyhow::Result<Result<(), CallToolResult>> {
    let path = board.to_path_buf();
    let result = with_bound_board_ipc_classified(ctx, board, move |client, document| {
        Ok(request_refill_and_wait(client, document)
            .map_err(|error| uncertain(&path, "refill_zones", error)))
    })
    .await?;
    Ok(match result {
        Ok(BoardBinding::Bound(result)) => result,
        Ok(BoardBinding::Unserved { absence, message }) => {
            Err(crate::tools::ipc_unserved_result(absence, &message))
        }
        Err(error) => Err(target_failure(error)),
    })
}

async fn run_check(
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board: &Path,
    args: &Value,
) -> anyhow::Result<Result<(cli::DrcReport, DrcSourceEvidence, Vec<u8>), CallToolResult>> {
    let option = |field: &str| -> Result<bool, CallToolResult> {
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
    };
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
            if refill {
                if let Err(error) = client.refill_zones_in(document) {
                    return Ok(Err(uncertain(&path, "synchronize_drc_source", error)));
                }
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
            Err(error) => return Ok(Err(target_failure(error))),
        }
    } else {
        match read_snapshot(board).await {
            Ok(snapshot) => snapshot,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Err(CallToolResult::error_kind(
                    ToolErrorKind::file_not_found(board),
                    format!("DRC board not found: '{}'", board.display()),
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                return Ok(Err(invalid_arg("board", &error.to_string())));
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not read DRC board {}", board.display()));
            }
        }
    };
    // CLI refill is analysis-only. In synchronized mode the persisted IPC fill
    // is authoritative, so do not refill a second time in a different process.
    let report =
        match cli::run_drc_with(&ctx.config.kicad_cli, board, refill && !sync, skip_creepage).await
        {
            Ok(report) => report,
            Err(error) if sync => {
                return Ok(Err(uncertain_after_save(
                    board,
                    "drc_after_save",
                    error,
                    &saved_snapshot,
                    refill,
                )))
            }
            Err(error) => return Err(error),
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
                ToolErrorKind::Conflict { paths: vec![board.display().to_string()] },
                format!("{reason}. No DRC result was accepted. Check the saved PCB and retry when it is stable."),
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
pub(crate) fn verify_saved_board(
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
    use crate::{mcp::handler::McpHandler, test_support::MockIpcServer, tools::ServerConfig};
    use copperpour_ipc::gen::kiapi;
    use prost::Message;
    use std::sync::{Arc, Mutex};

    const OLD: &str = include_str!("../../../copperpour-core/tests/fixtures/drc_ownership_j1.kicad_pcb");
    const LIVE: &str = include_str!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb");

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

    fn body_of(result: &CallToolResult) -> Value {
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected a JSON text result");
        };
        serde_json::from_str(text).unwrap()
    }

    fn response(message: Option<prost_types::Any>, busy: bool) -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: if busy {
                    kiapi::common::ApiStatusCode::AsBusy
                } else {
                    kiapi::common::ApiStatusCode::AsOk
                } as i32,
                error_message: String::new(),
            }),
            header: None,
            message,
        }
    }

    fn packed(message: impl Message, name: &str) -> Option<prost_types::Any> {
        Some(prost_types::Any {
            type_url: format!("type.googleapis.com/{name}"),
            value: message.encode_to_vec(),
        })
    }

    async fn call(
        tool: &str,
        board: &Path,
        address: &str,
        executable: &Path,
        extra: Value,
    ) -> Value {
        let handler = handler(address, executable).await;
        call_served(&handler, tool, board, extra).await
    }

    async fn handler(address: &str, executable: &Path) -> McpHandler {
        crate::test_handler(ServerConfig {
            kicad_cli: executable.display().to_string(),
            kicad_binary: String::new(),
            ipc_address: address.into(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap()
    }

    async fn call_served(handler: &McpHandler, tool: &str, board: &Path, extra: Value) -> Value {
        let mut args = json!({"board": board.display().to_string()});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let result = handler
            .handle_message(json!({"jsonrpc":"2.0", "id":408,
            "method":"tools/call", "params":{"name":tool,"arguments":args}}))
            .await
            .unwrap()
            .result
            .unwrap();
        let mut body: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        body["isError"] = result["isError"].clone();
        body
    }

    fn cli_fixture(dir: &Path, _board: &Path) -> std::path::PathBuf {
        let report_fixture = dir.join("fixture-report.json");
        std::fs::write(
            &report_fixture,
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
        )
        .unwrap();
        let fixture_path = report_fixture.display();
        let stderr = dir.join("fixture-stderr.txt");
        let stderr = stderr.display();
        cli::test_support::write_script(
            dir,
            "drc-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 cp '{fixture_path}' \"$out\"\n\
                 cp \"$last\" \"$last.observed\"\n\
                 if [ -f '{stderr}' ]; then cat '{stderr}' >&2; fi\n\
                 printf '%s\\n' \"$@\" > \"$last.cli-args\"\nexit 0\n"
            ),
            &format!(
                "@echo off\r\nset prev=\r\nset refill=\r\n:loop\r\nif \"%~1\"==\"\" goto done\r\nif \"%prev%\"==\"--output\" set out=%~1\r\nif \"%~1\"==\"--refill-zones\" set refill=--refill-zones\r\nset prev=%~1\r\nset last=%~1\r\nshift\r\ngoto loop\r\n:done\r\ncopy /y \"{fixture_path}\" \"%out%\" >nul\r\ncopy /y \"%last%\" \"%last%.observed\" >nul\r\nif exist \"{stderr}\" type \"{stderr}\" 1>&2\r\necho %refill%> \"%last%.cli-args\"\r\nexit /b 0\r\n"
            ),
        )
    }

    fn mock(board: &Path, commands: Arc<Mutex<Vec<String>>>, mode: &'static str) -> MockIpcServer {
        let path = board.to_path_buf();
        let busy = Arc::new(Mutex::new(false));
        MockIpcServer::spawn("drc-sync", move |request| {
            let command = request.message.unwrap();
            let name = command.type_url.rsplit('/').next().unwrap().to_string();
            commands.lock().unwrap().push(name.clone());
            if mode == "no-pcb-editor" && name == "kiapi.common.commands.GetOpenDocuments" {
                return kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: kiapi::common::ApiStatusCode::AsUnhandled as i32,
                        error_message: "No PCB editor serves this command".into(),
                    }),
                    ..Default::default()
                };
            }
            // Like KiCad 10.0.8: GetOpenDocuments never reports AS_BUSY, the
            // item reads (and saves) do. The readiness probe must see this.
            if *busy.lock().unwrap() && name == "kiapi.common.commands.GetItems" {
                if mode == "readiness-fail" {
                    let mut rejected = response(None, false);
                    rejected.status.as_mut().unwrap().status =
                        kiapi::common::ApiStatusCode::AsBadRequest as i32;
                    return rejected;
                }
                if mode != "busy-forever" {
                    *busy.lock().unwrap() = false;
                }
                return response(None, true);
            }
            let document = |filename: &str| kiapi::common::types::DocumentSpecifier {
                r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                identifier: Some(
                    kiapi::common::types::document_specifier::Identifier::BoardFilename(
                        filename.into(),
                    ),
                ),
                project: Some(kiapi::common::types::ProjectSpecifier {
                    name: "clock".into(),
                    path: path.parent().unwrap().display().to_string(),
                }),
            };
            match name.as_str() {
                "kiapi.common.commands.GetOpenDocuments" => response(
                    packed(
                        kiapi::common::commands::GetOpenDocumentsResponse {
                            documents: if mode == "wrong" {
                                vec![document("other.kicad_pcb")]
                            } else {
                                vec![
                                    document("other.kicad_pcb"),
                                    document(path.file_name().unwrap().to_str().unwrap()),
                                ]
                            },
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    ),
                    false,
                ),
                "kiapi.common.commands.GetItems" => response(
                    packed(
                        kiapi::common::commands::GetItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            items: vec![],
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    ),
                    false,
                ),
                "kiapi.board.commands.RefillZones" => {
                    let cmd = kiapi::board::commands::RefillZones::decode(command.value.as_slice())
                        .unwrap();
                    assert_eq!(
                        cmd.board.unwrap(),
                        document(path.file_name().unwrap().to_str().unwrap())
                    );
                    if mode == "refill-fail" {
                        let mut rejected = response(None, false);
                        rejected.status.as_mut().unwrap().status =
                            kiapi::common::ApiStatusCode::AsBadRequest as i32;
                        return rejected;
                    }
                    *busy.lock().unwrap() = mode != "save-fail";
                    response(None, false)
                }
                "kiapi.common.commands.SaveDocument" => {
                    let cmd =
                        kiapi::common::commands::SaveDocument::decode(command.value.as_slice())
                            .unwrap();
                    assert_eq!(
                        cmd.document.unwrap(),
                        document(path.file_name().unwrap().to_str().unwrap())
                    );
                    if mode == "save-fail" {
                        let mut rejected = response(None, false);
                        rejected.status.as_mut().unwrap().status =
                            kiapi::common::ApiStatusCode::AsBadRequest as i32;
                        rejected
                    } else {
                        if mode != "stale" {
                            std::fs::write(&path, LIVE).unwrap();
                        }
                        if mode == "report-fail" {
                            let report = path.with_extension("report");
                            if !report.exists() {
                                std::fs::create_dir(report).unwrap();
                            }
                        }
                        response(None, false)
                    }
                }
                "kiapi.common.commands.SaveDocumentToString" => {
                    let request = kiapi::common::commands::SaveDocumentToString::decode(
                        command.value.as_slice(),
                    )
                    .unwrap();
                    let asked_document = document(path.file_name().unwrap().to_str().unwrap());
                    assert_eq!(request.document, Some(asked_document.clone()));
                    response(
                        packed(
                            kiapi::common::commands::SavedDocumentResponse {
                                contents: LIVE.into(),
                                document: Some(asked_document),
                            },
                            "kiapi.common.commands.SavedDocumentResponse",
                        ),
                        false,
                    )
                }
                _ => panic!("unexpected IPC command: {name}"),
            }
        })
    }

    fn drc_rule_report() -> Value {
        let row = |severity: &str, rule: &str| json!({"severity":severity,"type":rule,"description":rule,"items":[]});
        let mut violations = vec![row("error", "clearance"); 4];
        violations.extend([row("warning", "clearance"), row("info", "info_rule")]);
        json!({"violations":violations,
            "unconnected_items":[row("error","unconnected"),row("warning","clearance")],
            "schematic_parity":[row("warning","parity"),row("error","clearance")]})
    }

    #[tokio::test]
    async fn drc_rule_summary_counts_every_selected_category_before_the_display_limit() {
        for limit in [0, 1, 50] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            std::fs::write(
                dir.path().join("fixture-report.json"),
                drc_rule_report().to_string(),
            )
            .unwrap();
            let body = call("run_drc", &board, "", &executable, json!({"limit":limit})).await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(
                body["by_rule"],
                json!({"clearance":{"errors":5,"warnings":2},"unconnected":{"errors":1,"warnings":0},"parity":{"errors":0,"warnings":1}})
            );
            assert_eq!(body["rules_filter"], Value::Null);
            assert_eq!(body["errors"], 6);
            assert_eq!(body["warnings"], 3);
            assert_eq!(body["filtered_count"], 9);
            assert_eq!(body["shown"], limit.min(9));
            assert_eq!(body["truncated"], limit < 9);
            assert_eq!(body["total_violations"], 10);
            assert_eq!(body["design_rule_violations"], 6);
            assert_eq!(body["unconnected_items"], 2);
            assert_eq!(body["schematic_parity"], 2);
            if limit > 0 {
                assert_eq!(body["violations"][0]["rule"], "clearance");
            }
        }
    }

    /// The `drc` summaries of the two readiness tools for the same board and
    /// stand-in kicad-cli.
    async fn readiness_drc_summaries(
        board: &Path,
        executable: &Path,
    ) -> [(&'static str, Value); 2] {
        let schematic = board.with_file_name("review.kicad_sch");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
            &schematic,
        )
        .unwrap();
        let review = json!({"schematic": schematic.display().to_string()});
        let validate = call(
            "validate_for_manufacturing",
            board,
            "",
            executable,
            json!({}),
        )
        .await;
        let review = call("run_design_review", board, "", executable, review).await;
        assert_eq!(validate["isError"], false, "{validate}");
        assert_eq!(review["isError"], false, "{review}");
        [
            ("validate_for_manufacturing", validate["drc"].clone()),
            ("run_design_review", review["design_review"]["drc"].clone()),
        ]
    }

    /// A check set to ignore is not run, so it never appears among the
    /// findings. The summary names the checks KiCad's report lists as
    /// ignored, and says null, not "none", for a report without that list.
    /// The readiness tools carry the same list in their `drc` summaries.
    #[tokio::test]
    async fn drc_and_readiness_tools_name_the_checks_the_report_ignored() {
        // Not in alphabetical order: the keys keep KiCad's order.
        let ignored = json!([
            {"key": "silk_overlap", "description": "Silkscreen overlap"},
            {"key": "silk_edge_clearance", "description": "Silkscreen clipped by board edge"}
        ]);
        for (listed, expected) in [
            (
                Some(ignored),
                json!(["silk_overlap", "silk_edge_clearance"]),
            ),
            (Some(json!([])), json!([])),
            (None, Value::Null),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let mut report = drc_rule_report();
            if let Some(listed) = listed {
                report["ignored_checks"] = listed;
            }
            std::fs::write(dir.path().join("fixture-report.json"), report.to_string()).unwrap();

            for tool in ["run_drc", "get_drc_violations"] {
                let body = call(tool, &board, "", &executable, json!({})).await;
                assert_eq!(body["isError"], false, "{tool}: {body}");
                assert_eq!(body["ignored_checks"], expected, "{tool}: {body}");
                assert_eq!(body["outcome"]["status"], "complete", "{tool}: {body}");
                assert_eq!(body["outcome"]["completed"], 3, "{tool}: {body}");
            }
            for (tool, drc) in readiness_drc_summaries(&board, &executable).await {
                assert_eq!(drc.get("ignored_checks"), Some(&expected), "{tool}: {drc}");
                assert_eq!(
                    drc.get("ignored_checks_diagnostic"),
                    Some(&Value::Null),
                    "{tool}: {drc}"
                );
            }
        }
    }

    /// KiCad 10.0.6 and later keep at most 199 violations of a check, 499 of
    /// `clearance` and of `unconnected_items`. Both tools name each rule whose
    /// count reached or passed its limit, with that count, whatever the
    /// severity, rule and display filters; a rule one short of its limit is not
    /// named. The first report is KiCad 10.0.8's, stopped at 199
    /// `silk_overlap`.
    #[tokio::test]
    async fn drc_tools_name_the_rules_whose_count_reached_kicads_limit() {
        let row = |severity: &str, rule: &str| json!({"severity":severity,"type":rule,"description":rule,"items":[]});
        let rows = |severity: &str, rule: &str, count: usize| vec![row(severity, rule); count];
        let capped = |clearance: usize, unconnected: usize| {
            let mut violations = rows("warning", "via_dangling", 100);
            violations.extend(rows("error", "via_dangling", 99));
            violations.extend(rows("warning", "silk_overlap", 198));
            violations.extend(rows("error", "clearance", clearance));
            // KiCad before 10.0.6 can record past the limit.
            violations.extend(rows("error", "courtyards_overlap", 205));
            json!({"violations": violations,
                "unconnected_items": rows("error", "unconnected_items", unconnected),
                "schematic_parity": []})
        };
        let kicad: Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/drc_report_at_limit_kicad10.json"
        ))
        .unwrap();
        for (report, expected) in [
            (kicad, json!({"silk_overlap": 199})),
            (
                capped(498, 499),
                json!({"courtyards_overlap": 205, "unconnected_items": 499, "via_dangling": 199}),
            ),
            (
                capped(499, 498),
                json!({"clearance": 499, "courtyards_overlap": 205, "via_dangling": 199}),
            ),
            (drc_rule_report(), json!({})),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            std::fs::write(dir.path().join("fixture-report.json"), report.to_string()).unwrap();
            for (tool, extra) in [
                ("run_drc", json!({})),
                (
                    "run_drc",
                    json!({"severity": "error", "rules": ["silk_overlap"], "limit": 0}),
                ),
                ("get_drc_violations", json!({})),
                (
                    "get_drc_violations",
                    json!({"severity": "error", "limit": 0}),
                ),
            ] {
                let body = call(tool, &board, "", &executable, extra.clone()).await;
                assert_eq!(body["isError"], false, "{tool} {extra}: {body}");
                assert_eq!(
                    body["rules_at_kicad_limit"], expected,
                    "{tool} {extra}: {body}"
                );
            }
        }
    }

    #[tokio::test]
    async fn drc_rule_filter_selects_exact_names_and_preserves_the_complete_report() {
        for (extra, expected, count, errors, warnings, filter) in [
            (
                json!({"rules":["parity"]}),
                json!({"parity":{"errors":0,"warnings":1}}),
                1,
                0,
                1,
                json!(["parity"]),
            ),
            (
                json!({"rules":["unconnected","clearance","clearance"]}),
                json!({"clearance":{"errors":5,"warnings":2},"unconnected":{"errors":1,"warnings":0}}),
                8,
                6,
                2,
                json!(["clearance", "unconnected"]),
            ),
            (
                json!({"rules":["clearance"],"severity":"error"}),
                json!({"clearance":{"errors":5,"warnings":0}}),
                5,
                5,
                0,
                json!(["clearance"]),
            ),
            (json!({"rules":[]}), json!({}), 0, 0, 0, json!([])),
            (
                json!({"rules":["CLEARANCE"]}),
                json!({}),
                0,
                0,
                0,
                json!(["CLEARANCE"]),
            ),
            (
                json!({"rules":["info_rule"]}),
                json!({}),
                0,
                0,
                0,
                json!(["info_rule"]),
            ),
            (
                json!({"rules":["info_rule"],"severity":"info"}),
                json!({"info_rule":{"errors":0,"warnings":0}}),
                1,
                0,
                0,
                json!(["info_rule"]),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            std::fs::write(
                dir.path().join("fixture-report.json"),
                drc_rule_report().to_string(),
            )
            .unwrap();
            let output = dir.path().join("reports/full.json");
            let mut args = extra;
            args["limit"] = json!(1);
            args["output"] = json!(output);
            let body = call("run_drc", &board, "", &executable, args).await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(body["by_rule"], expected, "{body}");
            assert_eq!(body["rules_filter"], filter);
            assert_eq!(body["filtered_count"], count);
            assert_eq!(body["errors"], errors);
            assert_eq!(body["warnings"], warnings);
            assert_eq!(body["shown"], count.min(1));
            assert_eq!(body["truncated"], count > 1);
            let rows = body["violations"].as_array().unwrap();
            assert_eq!(rows.len(), count.min(1) as usize);
            for row in rows {
                assert!(filter.as_array().unwrap().contains(&row["rule"]));
            }
            assert_eq!(body["total_violations"], 10);
            assert_eq!(body["design_rule_violations"], 6);
            assert_eq!(body["unconnected_items"], 2);
            assert_eq!(body["schematic_parity"], 2);
            assert!(
                board.with_extension("kicad_pcb.observed").exists(),
                "even an empty filter runs DRC"
            );
            let report: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
            assert_eq!(report["violations"].as_array().unwrap().len(), 6);
            assert_eq!(report["unconnected_items"].as_array().unwrap().len(), 2);
            assert_eq!(report["schematic_parity"].as_array().unwrap().len(), 2);
            assert!(report["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["severity"] == "info"));
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
    }

    #[tokio::test]
    async fn drc_rule_summary_obeys_severity_even_when_info_is_not_an_error_or_warning() {
        for (severity, expected, count, warnings) in [
            (
                "error",
                json!({"clearance":{"errors":5,"warnings":0},"unconnected":{"errors":1,"warnings":0}}),
                6,
                0,
            ),
            (
                "info",
                json!({"clearance":{"errors":5,"warnings":2},"unconnected":{"errors":1,"warnings":0},"parity":{"errors":0,"warnings":1},"info_rule":{"errors":0,"warnings":0}}),
                10,
                3,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            std::fs::write(
                dir.path().join("fixture-report.json"),
                drc_rule_report().to_string(),
            )
            .unwrap();
            let body = call(
                "run_drc",
                &board,
                "",
                &executable,
                json!({"severity":severity,"limit":0}),
            )
            .await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(body["by_rule"], expected);
            assert_eq!(body["filtered_count"], count);
            assert_eq!(body["errors"], 6);
            assert_eq!(body["warnings"], warnings);
        }
    }

    #[tokio::test]
    async fn drc_rule_summary_empty_evidence_keeps_missing_categories_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(
            dir.path().join("fixture-report.json"),
            r#"{"violations":[]}"#,
        )
        .unwrap();
        let body = call("run_drc", &board, "", &executable, json!({"limit":0})).await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(body["by_rule"], json!({}));
        assert_eq!(body["filtered_count"], 0);
        assert_eq!(body["shown"], 0);
        assert_eq!(body["truncated"], false);
        assert!(body["unconnected_items"].is_null());
        assert!(body["schematic_parity"].is_null());
        assert_eq!(
            body["categories_not_reported"],
            json!(["unconnected_items", "schematic_parity"])
        );
    }

    #[tokio::test]
    async fn drc_rules_bad_schema_inputs_refuse_before_cli_or_report_work() {
        for value in [
            json!(null),
            json!("clearance"),
            json!(1),
            json!(false),
            json!(["clearance", 1]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let output = dir.path().join("reports/full.json");
            let body = call(
                "run_drc",
                &board,
                "",
                &executable,
                json!({"rules":value,"output":output,"sync_live_board":true}),
            )
            .await;
            assert_eq!(body["isError"], true, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument");
            assert!(body["error"]["field"]
                .as_str()
                .unwrap()
                .starts_with("rules"));
            assert!(!board.with_extension("kicad_pcb.observed").exists());
            assert!(!output.exists());
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
    }

    #[tokio::test]
    #[ignore = "requires kicad-cli; checks only a disposable native board copy"]
    async fn drc_rule_native_summary_and_filter_keep_full_report_and_source() {
        let executable = std::path::PathBuf::from(
            crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
        );
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let first_output = dir.path().join("all.json");
        let all = call(
            "run_drc",
            &board,
            "",
            &executable,
            json!({"limit":0,"output":first_output}),
        )
        .await;
        assert_eq!(all["isError"], false, "{all}");
        assert_eq!(all["shown"], 0);
        let map = all["by_rule"].as_object().unwrap();
        assert!(!map.is_empty(), "native fixture has violations");
        let (rule, counts) = map.iter().next().unwrap();
        let selected_output = dir.path().join("selected.json");
        let selected = call(
            "run_drc",
            &board,
            "",
            &executable,
            json!({"limit":1,"rules":[rule],"output":selected_output}),
        )
        .await;
        assert_eq!(selected["isError"], false, "{selected}");
        assert_eq!(selected["by_rule"], json!({(rule):counts}));
        assert_eq!(
            selected["filtered_count"].as_u64().unwrap(),
            counts["errors"].as_u64().unwrap() + counts["warnings"].as_u64().unwrap()
        );
        assert_eq!(selected["violations"][0]["rule"], rule.as_str());
        for key in [
            "total_violations",
            "design_rule_violations",
            "unconnected_items",
            "schematic_parity",
        ] {
            assert_eq!(selected[key], all[key], "{key}");
        }
        let first: Value = serde_json::from_slice(&std::fs::read(first_output).unwrap()).unwrap();
        let second: Value =
            serde_json::from_slice(&std::fs::read(selected_output).unwrap()).unwrap();
        for key in ["violations", "unconnected_items", "schematic_parity"] {
            assert_eq!(first[key], second[key], "{key}");
        }
        assert_eq!(std::fs::read_to_string(board).unwrap(), OLD);
    }

    #[tokio::test]
    async fn bounded_drc_preserves_all_counts_categories_and_full_report() {
        for tool in ["run_drc", "get_drc_violations"] {
            for (extra, shown, truncated) in [
                (json!({}), 50, true),
                (json!({"limit": 1}), 1, true),
                (json!({"limit": 1.0}), 1, true),
                (json!({"limit": 0}), 0, true),
                (json!({"limit": 52}), 52, false),
                (json!({"limit": 100}), 52, false),
                (json!({"limit": 53, "severity": "info"}), 53, false),
                (json!({"limit": 1, "severity": "error"}), 1, true),
                (json!({"limit": 1, "severity": "info"}), 1, true),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("clock.kicad_pcb");
                std::fs::write(&board, OLD).unwrap();
                let executable = cli_fixture(dir.path(), &board);
                // Generated report rows test presentation, not KiCad geometry.
                let row = |severity: &str, name: &str| {
                    json!({
                        "severity": severity, "type": name, "description": name, "items": []
                    })
                };
                let raw = json!({
                    "violations": (0..50).map(|i| row("error", &format!("rule_{i}"))).collect::<Vec<_>>(),
                    "unconnected_items": [row("warning", "unconnected")],
                    "schematic_parity": [row("error", "parity"), row("info", "detail")]
                });
                std::fs::write(dir.path().join("fixture-report.json"), raw.to_string()).unwrap();
                let output = dir.path().join("reports/full.json");
                let mut args = extra;
                args["output"] = json!(output);
                let body = call(tool, &board, "", &executable, args.clone()).await;
                assert_eq!(body["isError"], false, "{body}");
                assert_eq!(body["shown"], shown, "{body}");
                assert_eq!(body["truncated"], truncated);
                let rows = body["violations"].as_array().unwrap();
                assert_eq!(rows.len(), shown);
                if shown > 0 {
                    assert_eq!(rows[0]["rule"], "rule_0");
                }
                if shown >= 52 {
                    assert_eq!(rows[50]["rule"], "unconnected");
                    assert_eq!(rows[51]["rule"], "parity");
                }
                if shown == 53 {
                    assert_eq!(rows[52]["rule"], "detail");
                }
                let expected_filtered = match args["severity"].as_str() {
                    Some("error") => 51,
                    Some("info") => 53,
                    _ => 52,
                };
                assert_eq!(body["filtered_count"], expected_filtered);
                assert_eq!(
                    body[if tool == "run_drc" {
                        "total_violations"
                    } else {
                        "total"
                    }],
                    53
                );
                assert_eq!(body["design_rule_violations"], 50);
                assert_eq!(body["unconnected_items"], 1);
                assert_eq!(body["schematic_parity"], 2);
                assert_eq!(body["categories_not_reported"], json!([]));
                assert_eq!(body["source"], "saved_file");
                if tool == "run_drc" {
                    assert_eq!(body["errors"], 51);
                    assert_eq!(
                        body["warnings"],
                        if args["severity"] == "error" { 0 } else { 1 }
                    );
                }
                let report: Value =
                    serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
                assert_eq!(report["violations"].as_array().unwrap().len(), 50);
                assert_eq!(report["unconnected_items"].as_array().unwrap().len(), 1);
                assert_eq!(report["schematic_parity"].as_array().unwrap().len(), 2);
                assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires kicad-cli; operates only on a disposable native fixture copy"]
    async fn bounded_drc_native_cli_preserves_complete_report_and_ownership() {
        let executable = std::path::PathBuf::from(
            crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
        );
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let output = dir.path().join("report.json");
            let body = call(
                tool,
                &board,
                "",
                &executable,
                json!({"limit":1, "output":output}),
            )
            .await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(body["shown"], 1, "{body}");
            assert_eq!(body["truncated"], true);
            assert!(body["filtered_count"].as_u64().unwrap() > 1);
            let report: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
            let rows: Vec<_> = ["violations", "unconnected_items", "schematic_parity"]
                .into_iter()
                .filter_map(|key| report[key].as_array())
                .flatten()
                .collect();
            assert_eq!(
                rows.len() as u64,
                body[if tool == "run_drc" {
                    "total_violations"
                } else {
                    "total"
                }]
                .as_u64()
                .unwrap()
            );
            let first = &body["violations"][0];
            assert!(!first["items"].as_array().unwrap().is_empty());
            assert!(!first["items"][0]["ownership_status"].is_null(), "{first}");
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
    }

    #[tokio::test]
    async fn bounded_drc_empty_or_missing_categories_are_not_truncated() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            std::fs::write(
                dir.path().join("fixture-report.json"),
                r#"{"violations":[]}"#,
            )
            .unwrap();
            let body = call(tool, &board, "", &executable, json!({"limit": 0})).await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(body["shown"], 0);
            assert_eq!(body["truncated"], false);
            assert_eq!(body["filtered_count"], 0);
            assert!(body["unconnected_items"].is_null());
            assert!(body["schematic_parity"].is_null());
            assert_eq!(
                body["categories_not_reported"],
                json!(["unconnected_items", "schematic_parity"])
            );
            assert_eq!(body["outcome"]["status"], "partial", "{body}");
            assert_eq!(body["outcome"]["requested"], 3, "{body}");
            assert_eq!(body["outcome"]["completed"], 1, "{body}");
            assert_eq!(body["outcome"]["failed"], 2, "{body}");
        }
    }

    #[tokio::test]
    async fn served_drc_synchronizes_exact_board_and_waits_before_save() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), "ok");
            let result = call(
                tool,
                &board,
                server.address(),
                &executable,
                json!({"sync_live_board":true,"refill_zones":true}),
            )
            .await;
            assert_eq!(result["isError"], false, "{result}");
            assert_eq!(result["source"], "saved_file");
            assert_eq!(result["live_board_synced"], true);
            assert_eq!(result["zone_refill_source"], "ipc");
            assert_eq!(result["sources"]["board"], "saved_board");
            assert_eq!(result["sources"]["drc"], "kicad_cli");
            assert_eq!(
                result["source_evidence"]["reason"],
                "live_board_saved_for_drc"
            );
            assert_eq!(
                std::fs::read_to_string(board.with_extension("kicad_pcb.observed")).unwrap(),
                LIVE
            );
            assert_snapshot_hash_matches_cli_input(&result, &board);
            assert!(!cli_refilled(&board));
            let seen = commands.lock().unwrap();
            let fill = seen
                .iter()
                .position(|s| s.ends_with("RefillZones"))
                .unwrap();
            let save = seen
                .iter()
                .position(|s| s.ends_with("SaveDocument"))
                .unwrap();
            assert!(
                save > fill + 2,
                "refill must be followed by busy/readiness observations: {seen:?}"
            );
            assert_eq!(
                seen.iter().filter(|s| s.ends_with("RefillZones")).count(),
                1
            );
            assert_eq!(
                seen.iter().filter(|s| s.ends_with("SaveDocument")).count(),
                1
            );
        }
    }

    #[tokio::test]
    async fn served_drc_refuses_wrong_target_save_failure_and_unproven_snapshot_before_cli() {
        for tool in ["run_drc", "get_drc_violations"] {
            for mode in [
                "wrong",
                "refill-fail",
                "readiness-fail",
                "save-fail",
                "stale",
            ] {
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("clock.kicad_pcb");
                std::fs::write(&board, OLD).unwrap();
                let executable = cli_fixture(dir.path(), &board);
                let commands = Arc::new(Mutex::new(Vec::new()));
                let server = mock(&board, commands.clone(), mode);
                let result = call(
                    tool,
                    &board,
                    server.address(),
                    &executable,
                    json!({"sync_live_board":true,"refill_zones": matches!(mode, "refill-fail" | "readiness-fail" | "save-fail")}),
                )
                .await;
                assert_eq!(result["isError"], true, "{mode}: {result}");
                assert!(!board.with_extension("kicad_pcb.observed").exists());
                assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
                if mode == "wrong" {
                    assert_eq!(result["outcome"]["status"], "failed", "{result}");
                    assert_eq!(result["outcome"]["retry"]["safe"], true, "{result}");
                    assert!(!commands
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|s| s.ends_with("SaveDocument")));
                } else {
                    assert_eq!(result["outcome"]["status"], "uncertain", "{result}");
                    assert_eq!(result["outcome"]["retry"]["safe"], false, "{result}");
                }
                if matches!(mode, "readiness-fail" | "save-fail") {
                    assert_eq!(result["zone_refill_requested"], true, "{result}");
                    assert!(result.get("zones_refilled").is_none(), "{result}");
                    assert!(result.get("live_board_synced").is_none(), "{result}");
                    let commands = commands.lock().unwrap();
                    assert_eq!(
                        commands
                            .iter()
                            .filter(|s| s.ends_with("RefillZones"))
                            .count(),
                        1
                    );
                    assert_eq!(
                        commands
                            .iter()
                            .filter(|s| s.ends_with("SaveDocument"))
                            .count(),
                        usize::from(mode == "save-fail")
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn served_drc_reports_that_cli_did_not_start_without_a_pcb_editor() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "no-pcb-editor");
        let result = call(
            "run_drc",
            &board,
            server.address(),
            &executable,
            json!({"sync_live_board":true,"refill_zones":true}),
        )
        .await;

        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "editor_unavailable", "{result}");
        assert_eq!(
            result["recovery"]["cause"], "no_pcb_editor_at_endpoint",
            "{result}"
        );
        assert_eq!(result["recovery"]["mutation_outcome"], "none", "{result}");
        assert_eq!(
            *commands.lock().unwrap(),
            ["kiapi.common.commands.GetOpenDocuments"]
        );
        assert!(!board.with_extension("kicad_pcb.observed").exists());
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        assert!(
            result["message"]
                .as_str()
                .unwrap()
                .contains("CLI DRC was not started."),
            "{result}"
        );
    }

    #[tokio::test]
    async fn served_file_only_drc_does_not_require_ipc_or_save() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let root = board.with_extension("kicad_sch");
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../copperpour-core/tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
                &root,
            )
            .unwrap();
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), "ok");
            let executable = cli_fixture(dir.path(), &board);
            std::fs::write(dir.path().join("~clock.kicad_pcb.lck"), "{}").unwrap();
            let output = dir.path().join("saved-report.json");
            let default = call(tool, &board, server.address(), &executable, json!({})).await;
            assert_eq!(default["isError"], false, "{default}");
            assert_eq!(default["live_board_synced"], false, "{default}");
            assert_eq!(default["zones_refilled"], false, "{default}");
            assert!(!cli_refilled(&board));
            assert!(commands.lock().unwrap().is_empty());
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            let result = call(
                tool,
                &board,
                server.address(),
                &executable,
                json!({"output":output,"refill_zones":true}),
            )
            .await;
            assert_eq!(result["isError"], false, "{result}");
            assert_eq!(result["live_board_synced"], false);
            assert_eq!(result["zone_refill_source"], "kicad_cli");
            assert!(cli_refilled(&board));
            assert!(commands.lock().unwrap().is_empty());
            assert_eq!(
                result["sources"],
                json!({"board":"saved_board","drc":"kicad_cli","schematic":"saved_schematic"})
            );
            assert_eq!(result["source_evidence"]["schematic"]["root"], json!(root));
            assert_eq!(
                result["source_evidence"]["excludes_unsaved_editor_state"],
                true
            );
            assert_eq!(
                result["source_evidence"]["reason"],
                "saved_snapshot_only_with_editor_lock"
            );
            assert_snapshot_hash_matches_cli_input(&result, &board);
            let report: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
            assert_eq!(report["source_evidence"], result["source_evidence"]);
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
    }

    fn assert_snapshot_hash_matches_cli_input(result: &Value, board: &Path) {
        let seen = std::fs::read(board.with_extension("kicad_pcb.observed")).unwrap();
        let hash = sha256_hex(&seen);
        assert_eq!(result["source_evidence"]["board_sha256"], hash, "{result}");
    }

    fn cli_refilled(board: &Path) -> bool {
        std::fs::read_to_string(board.with_extension("kicad_pcb.cli-args"))
            .unwrap()
            .lines()
            .any(|arg| arg.trim() == "--refill-zones")
    }

    /// `skip_creepage` end to end: the served `run_drc` hands kicad-cli the
    /// board inside a view whose rules have no creepage, and says so.
    #[cfg(unix)]
    #[tokio::test]
    async fn served_skip_creepage_checks_the_view_and_says_so() {
        const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 8mm))\n\t(constraint creepage (min 8mm)))\n";
        for skip in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let seen = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            std::fs::write(board.with_extension("kicad_dru"), RULES).unwrap();
            // Records the board it was given and the rules beside it, then
            // writes an empty report where it was told to.
            let executable = cli::test_support::write_script(
                seen.path(),
                "drc-view-probe",
                &format!(
                    "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                     printf '%s' \"$last\" > '{seen}/board'\n\
                     cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules'\n\
                     printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[{{\"severity\":\"warning\",\"type\":\"parity\",\"description\":\"parity\",\"items\":[]}}]}}' > \"$out\"\nexit 0\n",
                    seen = seen.path().display()
                ),
                "@exit /b 1\r\n",
            );
            let result = call(
                "run_drc",
                &board,
                "",
                &executable,
                json!({"skip_creepage": skip}),
            )
            .await;
            assert_eq!(result["isError"], false, "{result}");
            let checked = std::path::PathBuf::from(
                std::fs::read_to_string(seen.path().join("board")).unwrap(),
            );
            let rules = std::fs::read_to_string(seen.path().join("rules")).unwrap();
            if skip {
                assert_eq!(result["creepage_skipped"], true, "{result}");
                assert_eq!(result["outcome"]["status"], "partial", "{result}");
                assert_eq!(result["outcome"]["failed"], 1, "{result}");
                assert_eq!(checked.file_name(), board.file_name());
                let view = checked.parent().unwrap();
                assert!(
                    view.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("copperpour-drc-"),
                    "kicad-cli must check the board inside the view: {}",
                    checked.display()
                );
                assert!(!view.exists(), "the view is removed after the DRC");
                assert!(!rules.contains("creepage"), "{rules}");
                assert!(
                    rules.contains("(constraint clearance (min 8mm)))"),
                    "{rules}"
                );
            } else {
                assert_eq!(result["creepage_skipped"], false, "{result}");
                assert_eq!(result["outcome"]["status"], "complete", "{result}");
                assert_eq!(checked, board);
                assert_eq!(rules, RULES);
            }
            assert_eq!(
                std::fs::read_to_string(board.with_extension("kicad_dru")).unwrap(),
                RULES,
                "the project's rules are never written"
            );
        }
    }

    #[tokio::test]
    async fn served_refill_waits_without_saving_and_refuses_wrong_board() {
        for mode in ["ok", "wrong"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), mode);
            let result = call(
                "refill_zones",
                &board,
                server.address(),
                Path::new(""),
                json!({}),
            )
            .await;
            assert_eq!(result["isError"], mode == "wrong", "{result}");
            let seen = commands.lock().unwrap();
            assert!(!seen.iter().any(|s| s.ends_with("SaveDocument")));
            if mode == "ok" {
                assert_eq!(result["zones_refilled"], true);
                assert_eq!(result["saved"], false);
            }
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
    }

    #[test]
    fn readiness_deadline_does_not_replay_refill() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "busy-forever");
        let client = copperpour_ipc::KiCadIpcClient::new(server.address());
        client.find_open_board(&board).unwrap();
        client.refill_zones().unwrap();
        assert!(client.wait_for_board_ready(Duration::ZERO).is_err());
        assert_eq!(
            commands
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.ends_with("RefillZones"))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn served_drc_rejects_malformed_options_and_missing_ipc_without_writes() {
        for tool in ["run_drc", "get_drc_violations"] {
            for extra in [
                json!({"sync_live_board":"true"}),
                json!({"refill_zones":1}),
                json!({"sync_live_board":true}),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("clock.kicad_pcb");
                std::fs::write(&board, OLD).unwrap();
                let executable = cli_fixture(dir.path(), &board);
                let result = call(tool, &board, "", &executable, extra).await;
                assert_eq!(result["isError"], true, "{result}");
                assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
                assert!(!board.with_extension("kicad_pcb.observed").exists());
            }
        }
    }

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

    #[tokio::test]
    async fn served_drc_does_not_accept_changed_source_or_cli_failure_after_save() {
        for tool in ["run_drc", "get_drc_violations"] {
            for fail in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("clock.kicad_pcb");
                std::fs::write(&board, OLD).unwrap();
                std::fs::write(board.with_extension("kicad_pcb.replacement"), OLD).unwrap();
                cli_fixture(dir.path(), &board);
                let executable = if fail {
                    cli::test_support::write_script(
                        dir.path(),
                        "failing-drc",
                        "#!/bin/sh\nexit 1\n",
                        "@exit /b 1\r\n",
                    )
                } else {
                    cli_that_replaces_board(dir.path())
                };
                let commands = Arc::new(Mutex::new(Vec::new()));
                let server = mock(&board, commands.clone(), "ok");
                let result = call(
                    tool,
                    &board,
                    server.address(),
                    &executable,
                    json!({"sync_live_board":true,"refill_zones":true}),
                )
                .await;
                assert_eq!(result["isError"], true, "{result}");
                assert_eq!(result["error"]["kind"], "mutation_outcome_uncertain");
                assert_eq!(result["outcome"]["status"], "uncertain", "{result}");
                assert_eq!(
                    result["last_verified_save"],
                    json!({
                        "board": board,
                        "board_sha256": sha256_hex(LIVE.as_bytes()),
                        "zones_refilled": true,
                    }),
                    "{result}"
                );
                assert!(result.get("source_evidence").is_none(), "{result}");
                assert!(result.get("violations").is_none(), "{result}");
                assert_eq!(
                    result["outcome"]["retry"]["scope"], "inspect_target",
                    "{result}"
                );
                assert_eq!(
                    result["error"]["operation"],
                    if fail {
                        "drc_after_save"
                    } else {
                        "verify_drc_source"
                    }
                );
                assert_eq!(
                    commands
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|s| s.ends_with("SaveDocument"))
                        .count(),
                    1
                );
            }
        }
    }

    fn cli_that_replaces_board(dir: &Path) -> std::path::PathBuf {
        let fixture_path = dir.join("fixture-report.json");
        let fixture_path = fixture_path.display();
        cli::test_support::write_script(dir, "changing-drc",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 cp '{fixture_path}' \"$out\"\n\
                 cp \"$last.replacement\" \"$last\"\nexit 0\n"
            ),
            &format!(
                "@echo off\r\nset prev=\r\n:loop\r\nif \"%~1\"==\"\" goto done\r\nif \"%prev%\"==\"--output\" set out=%~1\r\nset prev=%~1\r\nset last=%~1\r\nshift\r\ngoto loop\r\n:done\r\ncopy /y \"{fixture_path}\" \"%out%\" >nul\r\ncopy /y \"%last%.replacement\" \"%last%\" >nul\r\nexit /b 0\r\n"
            ))
    }

    #[tokio::test]
    async fn saved_drc_refuses_to_publish_if_the_board_changes_during_the_check() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            let output = dir.path().join("report.json");
            std::fs::write(&board, OLD).unwrap();
            std::fs::write(board.with_extension("kicad_pcb.replacement"), LIVE).unwrap();
            cli_fixture(dir.path(), &board);
            let executable = cli_that_replaces_board(dir.path());
            let result = call(tool, &board, "", &executable, json!({"output":output})).await;

            assert_eq!(std::fs::read_to_string(&board).unwrap(), LIVE);
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "conflict", "{result}");
            assert_eq!(result["outcome"]["status"], "failed", "{result}");
            assert_eq!(result["outcome"]["source"], "unavailable", "{result}");
            assert!(result.get("source_evidence").is_none(), "{result}");
            assert!(!output.exists());
        }
    }

    #[cfg(feature = "issue-reporting")]
    fn isolated_reporter(
        handler: &McpHandler,
        dir: &Path,
    ) -> Arc<crate::issue_reporting::IssueReporter> {
        use crate::issue_reporting::{IssueReporter, IssueReportingConfig};

        let reporter = Arc::new(IssueReporter::with_overrides(
            IssueReportingConfig {
                enabled: true,
                capture: true,
                automatic: false,
            },
            None,
            Some(dir.join("pending-reports")),
            None,
            None,
            "stdio".into(),
            None,
        ));
        handler.set_issue_reporter(reporter.clone());
        reporter
    }

    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn served_drc_refusals_do_not_capture_reports_and_unexpected_failures_do() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            let replacement = board.with_extension("kicad_pcb.replacement");
            std::fs::write(&board, OLD).unwrap();
            std::fs::write(&replacement, OLD).unwrap();
            cli_fixture(dir.path(), &board);
            let executable = cli_that_replaces_board(dir.path());
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), "ok");
            let handler = handler(server.address(), &executable).await;
            let reporter = isolated_reporter(&handler, dir.path());
            assert!(reporter.list_pending().is_empty());

            let uncertain = call_served(
                &handler,
                tool,
                &board,
                json!({"sync_live_board":true,"refill_zones":true}),
            )
            .await;
            assert_eq!(uncertain["isError"], true, "{uncertain}");
            assert_eq!(uncertain["error"]["kind"], "mutation_outcome_uncertain");
            assert_eq!(uncertain["outcome"]["retry"]["scope"], "inspect_target");
            assert_eq!(
                uncertain["last_verified_save"]["board_sha256"],
                sha256_hex(LIVE.as_bytes())
            );
            assert_eq!(uncertain["last_verified_save"]["zones_refilled"], true);
            let captured = reporter.list_pending();
            assert_eq!(captured.len(), 1);
            assert_eq!(captured[0].count, 1);
            assert_eq!(captured[0].payload.tool.as_deref(), Some(tool));
            assert_eq!(
                captured[0].payload.error_kind.as_deref(),
                Some("mutation_outcome_uncertain")
            );

            let sidecar = board.with_extension("kicad_dru");
            let refused = call_served(&handler, tool, &board, json!({"output":sidecar})).await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert_eq!(refused["error"]["kind"], "invalid_argument");
            assert_eq!(refused["error"]["field"], "output");
            assert!(refused["message"]
                .as_str()
                .unwrap()
                .contains("No refill, save or CLI DRC"));
            assert!(!sidecar.exists());
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            assert_eq!(reporter.list_pending(), captured);

            let missing = dir.path().join("missing.kicad_pcb");
            let refused = call_served(&handler, tool, &missing, json!({})).await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert_eq!(refused["error"]["kind"], "file_not_found");
            assert_eq!(
                refused["error"]["absolute_path"],
                copperpour_sexp::paths::display_path(&missing)
            );
            assert!(refused["message"]
                .as_str()
                .unwrap()
                .contains("DRC board not found"));
            assert!(!missing.exists());
            assert_eq!(reporter.list_pending(), captured);

            let refused = call_served(&handler, tool, dir.path(), json!({})).await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert_eq!(refused["error"]["kind"], "invalid_argument");
            assert_eq!(refused["error"]["field"], "board");
            assert!(refused["message"]
                .as_str()
                .unwrap()
                .contains("requires a regular board file"));
            assert_eq!(reporter.list_pending(), captured);

            std::fs::write(&replacement, LIVE).unwrap();
            let conflict = call_served(&handler, tool, &board, json!({})).await;
            assert_eq!(conflict["isError"], true, "{conflict}");
            assert_eq!(conflict["error"]["kind"], "conflict");
            assert!(conflict["message"]
                .as_str()
                .unwrap()
                .contains("saved PCB changed during CLI DRC"));
            assert_eq!(reporter.list_pending(), captured);

            for (file, sync, kind, diagnostic) in [
                (
                    "report.kicad_pcb",
                    false,
                    "unsafe_file_fallback",
                    "KiCad editor lock",
                ),
                (
                    "sync-report.kicad_pcb",
                    true,
                    "unsafe_file_fallback",
                    "KiCad editor lock",
                ),
            ] {
                let output = dir.path().join(file);
                std::fs::copy(&board, &output).unwrap();
                copperpour_sexp::writer::test_hooks::lock_before_replace(&output, "{}");
                commands.lock().unwrap().clear();
                let refused = call_served(
                    &handler,
                    tool,
                    &board,
                    json!({"output":output,"sync_live_board":sync}),
                )
                .await;
                assert_eq!(refused["isError"], true, "{refused}");
                assert_eq!(refused["error"]["kind"], kind, "{refused}");
                assert!(refused["message"].as_str().unwrap().contains(diagnostic));
                assert_eq!(refused["report_publication"], "refused");
                assert_eq!(refused["source_evidence"]["live_board_synced"], sync);
                assert_eq!(refused["outcome"]["retry"]["safe"], !sync);
                assert_eq!(
                    commands
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|s| s.ends_with("SaveDocument"))
                        .count(),
                    usize::from(sync)
                );
                assert_eq!(std::fs::read_to_string(&output).unwrap(), LIVE);
                assert_eq!(reporter.list_pending(), captured);
            }

            let output = dir.path().join("unverified.json");
            copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&output);
            let unverified = call_served(
                &handler,
                tool,
                &board,
                json!({"output":output,"sync_live_board":true}),
            )
            .await;
            assert_eq!(unverified["isError"], true, "{unverified}");
            assert_eq!(unverified["error"]["kind"], "mutation_outcome_uncertain");
            assert_eq!(unverified["error"]["operation"], "publish_drc_report");
            assert_eq!(unverified["report_publication"], "unverified");
            assert_eq!(unverified["outcome"]["retry"]["scope"], "inspect_target");
            assert_eq!(unverified["source_evidence"]["live_board_synced"], true);
            assert!(output.is_file());
            let after_publication = reporter.list_pending();
            assert_eq!(after_publication.len(), 2);
            assert!(after_publication.contains(&captured[0]));
            assert!(after_publication.iter().any(|entry| entry != &captured[0]
                && entry.count == 1
                && entry.payload.tool.as_deref() == Some(tool)
                && entry.payload.error_kind.as_deref() == Some("mutation_outcome_uncertain")));

            std::fs::write(
                dir.path().join("fixture-report.json"),
                r#"{"violations":[null]}"#,
            )
            .unwrap();
            let unexpected = call_served(&handler, tool, &board, json!({})).await;
            assert_eq!(unexpected["isError"], true, "{unexpected}");
            assert_eq!(unexpected["error"]["kind"], "handler_error");
            assert!(unexpected["message"]
                .as_str()
                .unwrap()
                .contains("no valid 'violations' array"));
            let pending = reporter.list_pending();
            assert_eq!(pending.len(), 3);
            assert!(after_publication
                .iter()
                .all(|report| pending.contains(report)));
            assert!(pending.iter().any(|entry| entry.count == 1
                && entry.payload.tool.as_deref() == Some(tool)
                && entry.payload.error_kind.as_deref() == Some("handler_error")));
        }
    }

    #[tokio::test]
    async fn served_report_failure_preserves_completed_sync_receipt_and_preflights_obvious_errors()
    {
        for tool in ["run_drc", "get_drc_violations"] {
            for preexisting in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("clock.kicad_pcb");
                std::fs::write(&board, OLD).unwrap();
                let executable = cli_fixture(dir.path(), &board);
                let output = board.with_extension("report");
                std::fs::write(
                    dir.path().join("fixture-report.json"),
                    r#"{"violations":[],"unconnected_items":[],"schematic_parity":[],"ignored_checks":[null]}"#,
                )
                .unwrap();
                std::fs::write(
                    dir.path().join("fixture-stderr.txt"),
                    // KiCad 10.0.8's German message (#1355).
                    "Konnte Schaltplannetzliste für Paritätstests nicht abrufen.\n",
                )
                .unwrap();
                if preexisting {
                    std::fs::create_dir(&output).unwrap();
                }
                let commands = Arc::new(Mutex::new(Vec::new()));
                let server = mock(&board, commands.clone(), "report-fail");
                let handler = handler(server.address(), &executable).await;
                #[cfg(feature = "issue-reporting")]
                let reporter = isolated_reporter(&handler, dir.path());
                let result = call_served(
                    &handler,
                    tool,
                    &board,
                    json!({"sync_live_board":true,"output":output.display().to_string()}),
                )
                .await;
                assert_eq!(result["isError"], true, "{result}");
                #[cfg(feature = "issue-reporting")]
                assert!(reporter.list_pending().is_empty());
                if preexisting {
                    assert_eq!(result["error"]["kind"], "invalid_argument");
                    assert_eq!(result["outcome"]["status"], "failed", "{result}");
                    assert!(commands.lock().unwrap().is_empty());
                    assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
                } else {
                    assert_eq!(result["error"]["kind"], "conflict");
                    assert!(result["message"]
                        .as_str()
                        .unwrap()
                        .contains("No report was published"));
                    assert!(output.is_dir());
                    assert_eq!(result["source_evidence"]["live_board_synced"], true);
                    assert_eq!(result["source_evidence"]["source"], "saved_file");
                    assert_eq!(result["outcome"]["status"], "partial", "{result}");
                    assert_eq!(
                        result["categories_not_reported"],
                        json!(["schematic_parity"])
                    );
                    assert!(result["ignored_checks_diagnostic"].is_string(), "{result}");
                    assert!(
                        result["schematic_parity_diagnostic"].is_string(),
                        "{result}"
                    );
                    assert_eq!(result["outcome"]["retry"]["safe"], false, "{result}");
                    assert_eq!(
                        result["outcome"]["retry"]["scope"], "inspect_target",
                        "{result}"
                    );
                    assert_snapshot_hash_matches_cli_input(&result, &board);
                    assert_eq!(std::fs::read_to_string(&board).unwrap(), LIVE);
                    assert_eq!(
                        commands
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|s| s.ends_with("SaveDocument"))
                            .count(),
                        1
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn report_output_cannot_replace_drc_inputs() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), "ok");
            let missing_parent = dir.path().join("not-created");
            let traversal_alias = missing_parent.join("..").join(board.file_name().unwrap());
            let existing_parent = dir.path().join("existing");
            std::fs::create_dir(&existing_parent).unwrap();
            let absent_rules = board.with_extension("kicad_dru");
            let absent_alias = existing_parent
                .join("..")
                .join(absent_rules.file_name().unwrap());
            for output in [absent_alias, absent_rules.join("nested/report.json")] {
                let refused = call(
                    tool,
                    &board,
                    server.address(),
                    &executable,
                    json!({"output":output}),
                )
                .await;
                assert_eq!(refused["isError"], true, "{refused}");
                assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused}");
                assert!(!absent_rules.exists());
            }
            let direct_inputs =
                ["kicad_pro", "kicad_dru", "kicad_sch"].map(|ext| board.with_extension(ext));
            for input in &direct_inputs {
                std::fs::write(input, b"source sentinel").unwrap();
            }
            for output in [&board, &traversal_alias]
                .into_iter()
                .chain(direct_inputs.iter())
            {
                let result = call(
                    tool,
                    &board,
                    server.address(),
                    &executable,
                    json!({"sync_live_board":true,"output":output}),
                )
                .await;
                assert_eq!(result["isError"], true, "{result}");
                assert_eq!(result["error"]["kind"], "invalid_argument", "{result}");
                assert!(commands.lock().unwrap().is_empty());
                assert!(!board.with_extension("kicad_pcb.observed").exists());
                assert!(!missing_parent.exists());
                assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            }
            for input in &direct_inputs {
                assert_eq!(std::fs::read(input).unwrap(), b"source sentinel");
            }
        }
    }

    #[tokio::test]
    async fn report_output_cannot_replace_a_saved_schematic_sheet() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour-core/tests/fixtures/project_ownership");
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("complex_hierarchy.kicad_pcb");
            let root = board.with_extension("kicad_sch");
            let child = dir.path().join("ampli_ht.kicad_sch");
            let renamed = dir.path().join("sheet-without-schematic-extension");
            std::fs::write(&board, OLD).unwrap();
            std::fs::copy(fixtures.join(root.file_name().unwrap()), &root).unwrap();
            std::fs::copy(fixtures.join(child.file_name().unwrap()), &child).unwrap();
            let original = std::fs::read_to_string(&child).unwrap();
            assert!(original.starts_with("(kicad_sch"));
            let unusual_header =
                original.replacen("(kicad_sch", "(\n# sheet header\n kicad_sch", 1);
            std::fs::write(&renamed, &unusual_header).unwrap();
            assert!(std::fs::read_to_string(&root)
                .unwrap()
                .contains("ampli_ht.kicad_sch"));
            let executable = cli_fixture(dir.path(), &board);
            for (output, contents) in [
                (&child, original.as_bytes()),
                (&renamed, unusual_header.as_bytes()),
            ] {
                if output == &renamed {
                    let root_text = std::fs::read_to_string(&root).unwrap();
                    std::fs::write(
                        &root,
                        root_text.replace(
                            "ampli_ht.kicad_sch",
                            renamed.file_name().unwrap().to_str().unwrap(),
                        ),
                    )
                    .unwrap();
                }
                let result = call(tool, &board, "", &executable, json!({"output":output})).await;
                assert_eq!(result["isError"], true, "{result}");
                assert_eq!(result["error"]["kind"], "invalid_argument");
                assert_eq!(result["error"]["field"], "output");
                assert_eq!(std::fs::read(output).unwrap(), contents);
                assert!(!board.with_extension("kicad_pcb.observed").exists());
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn report_output_does_not_populate_a_dangling_drc_input() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            let rules = board.with_extension("kicad_dru");
            let output = dir.path().join("settings.json");
            std::fs::write(&board, OLD).unwrap();
            std::os::unix::fs::symlink(&output, &rules).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let result = call(tool, &board, "", &executable, json!({"output":output})).await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "invalid_argument");
            assert_eq!(result["error"]["field"], "output");
            assert!(!output.exists());
            assert!(!board.with_extension("kicad_pcb.observed").exists());
            assert_eq!(std::fs::read_link(&rules).unwrap(), output);
        }
    }

    #[cfg(all(unix, feature = "issue-reporting"))]
    #[tokio::test]
    async fn report_path_inspection_error_remains_reportable() {
        use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let parent = dir.path().join("unsearchable");
            std::fs::create_dir(&parent).unwrap();
            let output = parent.join("report.json");
            let handler = handler("", &executable).await;
            let reporter = isolated_reporter(&handler, dir.path());
            let original = std::fs::metadata(&parent).unwrap().permissions();
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
            let error = output.canonicalize().unwrap_err();
            // Privileged runners bypass mode bits. Credit only an actual OS refusal.
            if error.kind() != ErrorKind::PermissionDenied {
                std::fs::set_permissions(&parent, original).unwrap();
                eprintln!("report-path I/O witness unavailable: {error}");
                return;
            }
            let result = call_served(&handler, tool, &board, json!({"output":output})).await;
            std::fs::set_permissions(&parent, original).unwrap();
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "handler_error");
            let message = result["message"].as_str().unwrap();
            assert!(
                message.contains("could not resolve DRC report destination"),
                "{message}"
            );
            assert!(message.contains(&error.to_string()), "{message}");
            let pending = reporter.list_pending();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].count, 1);
            assert_eq!(pending[0].payload.tool.as_deref(), Some(tool));
            assert_eq!(
                pending[0].payload.error_kind.as_deref(),
                Some("handler_error")
            );
            assert!(!output.exists());
            assert!(!board.with_extension("kicad_pcb.observed").exists());
        }
    }

    #[cfg(all(unix, feature = "issue-reporting"))]
    #[tokio::test]
    async fn saved_drc_reread_io_failure_remains_reportable() {
        use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            let output = dir.path().join("report.json");
            std::fs::write(&board, OLD).unwrap();
            let original = std::fs::metadata(&board).unwrap().permissions();
            std::fs::set_permissions(&board, std::fs::Permissions::from_mode(0o000)).unwrap();
            let permission_error = std::fs::read(&board).err();
            std::fs::set_permissions(&board, original.clone()).unwrap();
            let Some(error) =
                permission_error.filter(|error| error.kind() == ErrorKind::PermissionDenied)
            else {
                eprintln!(
                    "DRC source re-read I/O witness unavailable: mode bits did not prevent reading"
                );
                return;
            };
            let executable = cli::test_support::write_script(
                dir.path(),
                "revoke-board-read",
                "#!/bin/sh\nset -eu\nprev=\nfor a; do [ \"$prev\" != --output ] || out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\n\
                 chmod 000 \"$last\"\n",
                "",
            );
            let handler = handler("", &executable).await;
            let reporter = isolated_reporter(&handler, dir.path());
            let result = call_served(&handler, tool, &board, json!({ "output": output })).await;
            let observed = std::fs::metadata(&board).unwrap().permissions().mode();
            std::fs::set_permissions(&board, original).unwrap();
            assert_eq!(
                observed & 0o777,
                0,
                "CLI did not exercise the re-read failure"
            );
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "handler_error");
            let message = result["message"].as_str().unwrap();
            assert!(message.contains("could not re-read DRC board"), "{message}");
            assert!(message.contains(&error.to_string()), "{message}");
            let pending = reporter.list_pending();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].count, 1);
            assert_eq!(pending[0].payload.tool.as_deref(), Some(tool));
            assert_eq!(
                pending[0].payload.error_kind.as_deref(),
                Some("handler_error")
            );
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            assert!(!output.exists());
        }
    }

    #[cfg(all(unix, feature = "issue-reporting"))]
    #[tokio::test]
    async fn saved_drc_reread_after_parent_replacement_is_a_conflict() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let parent = dir.path().join("project");
            let board = parent.join("clock.kicad_pcb");
            let output = dir.path().join("report.json");
            std::fs::create_dir(&parent).unwrap();
            std::fs::write(&board, OLD).unwrap();
            let executable = cli::test_support::write_script(
                dir.path(),
                "replace-board-parent",
                "#!/bin/sh\nset -eu\nprev=\nfor a; do [ \"$prev\" != --output ] || out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\n\
                 parent=$(dirname \"$last\")\n\
                 mv \"$parent\" \"$parent.moved\"\n\
                 printf '%s' 'replacement' > \"$parent\"\n",
                "",
            );
            let handler = handler("", &executable).await;
            let reporter = isolated_reporter(&handler, dir.path());
            let result = call_served(&handler, tool, &board, json!({ "output": output })).await;
            assert_eq!(std::fs::read_to_string(&parent).unwrap(), "replacement");
            assert_eq!(
                std::fs::read_to_string(dir.path().join("project.moved/clock.kicad_pcb")).unwrap(),
                OLD
            );
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "conflict");
            assert!(reporter.list_pending().is_empty());
            assert!(!output.exists());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn redirected_report_parent_cannot_replace_a_drc_input() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            let rules = board.with_extension("kicad_dru");
            std::fs::write(&board, OLD).unwrap();
            std::fs::write(&rules, b"source rules").unwrap();
            let parent = dir.path().join("reports");
            std::fs::create_dir(&parent).unwrap();
            let output = parent.join(rules.file_name().unwrap());
            let executable = cli::test_support::write_script(
                dir.path(),
                "redirect-report",
                "#!/bin/sh\nset -eu\nprev=\nfor a; do [ \"$prev\" != --output ] || out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 dir=$(dirname \"$last\")\n\
                 rmdir \"$dir/reports\"\n\
                 ln -s \"$dir\" \"$dir/reports\"\n\
                 printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\n",
                "",
            );
            let handler = handler("", &executable).await;
            #[cfg(feature = "issue-reporting")]
            let reporter = isolated_reporter(&handler, dir.path());
            let result = call_served(&handler, tool, &board, json!({"output":output})).await;
            assert!(std::fs::symlink_metadata(&parent).unwrap().is_symlink());
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "conflict");
            assert!(result["message"]
                .as_str()
                .unwrap()
                .contains("No report was published"));
            assert_eq!(result["report_publication"], "refused");
            assert_eq!(result["outcome"]["status"], "partial");
            assert_eq!(
                result["source_evidence"]["board_sha256"],
                sha256_hex(OLD.as_bytes())
            );
            assert_eq!(std::fs::read(&rules).unwrap(), b"source rules");
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            #[cfg(feature = "issue-reporting")]
            assert!(reporter.list_pending().is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn report_destination_is_rechecked_after_staging() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            let rules = board.with_extension("kicad_dru");
            let output = dir.path().join("report.json");
            std::fs::write(&board, OLD).unwrap();
            std::fs::write(&rules, b"source rules").unwrap();
            std::fs::write(&output, b"old report").unwrap();
            let executable = cli_fixture(dir.path(), &board);
            copperpour_sexp::writer::test_hooks::link_before_final_check(&output, &rules);
            let result = call(tool, &board, "", &executable, json!({"output":output})).await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "conflict");
            assert_eq!(result["report_publication"], "refused");
            assert_eq!(result["outcome"]["status"], "partial");
            assert_eq!(std::fs::read_link(&output).unwrap(), rules);
            assert_eq!(std::fs::read(&rules).unwrap(), b"source rules");
        }
    }

    #[tokio::test]
    async fn saved_drc_distinguishes_unverified_publication_from_a_refusal() {
        use copperpour_sexp::writer::test_hooks;
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let output = dir.path().join("report.json");
            test_hooks::fail_directory_sync_after_replace(&output);
            let after_rename = call(tool, &board, "", &executable, json!({"output":output})).await;
            assert_eq!(after_rename["isError"], true, "{after_rename}");
            assert_eq!(
                after_rename["error"]["kind"], "mutation_outcome_uncertain",
                "{after_rename}"
            );
            assert_eq!(
                after_rename["outcome"]["status"], "partial",
                "{after_rename}"
            );
            assert_eq!(
                after_rename["outcome"]["retry"]["safe"], false,
                "{after_rename}"
            );
            assert_eq!(
                after_rename["report_publication"], "unverified",
                "{after_rename}"
            );
            let report: Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
            assert_eq!(report["source_evidence"], after_rename["source_evidence"]);

            test_hooks::save_after_replace(&output, "external replacement");
            let readback = call(tool, &board, "", &executable, json!({"output":output})).await;
            assert_eq!(readback["isError"], true, "{readback}");
            assert_eq!(readback["error"]["kind"], "mutation_outcome_uncertain");
            assert_eq!(readback["error"]["path"], output.display().to_string());
            assert_eq!(readback["report_publication"], "unverified");
            assert_eq!(readback["outcome"]["retry"]["scope"], "inspect_target");
            assert_eq!(
                std::fs::read_to_string(&output).unwrap(),
                "external replacement"
            );

            let output = dir.path().join("report.KICAD_PCB");
            std::fs::copy(&board, &output).unwrap();
            test_hooks::lock_before_replace(&output, "{}");
            let refused = call(tool, &board, "", &executable, json!({"output":output})).await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert_eq!(
                refused["error"]["kind"], "unsafe_file_fallback",
                "{refused}"
            );
            assert_eq!(refused["outcome"]["status"], "partial", "{refused}");
            assert_eq!(refused["report_publication"], "refused", "{refused}");
            assert_eq!(refused["outcome"]["retry"]["safe"], true, "{refused}");
            assert_snapshot_hash_matches_cli_input(&refused, &board);
            assert_eq!(std::fs::read_to_string(&output).unwrap(), OLD);
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
    }

    #[tokio::test]
    async fn ownership_enrichment_failure_is_not_counted_as_an_unchecked_category() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, [0xff]).unwrap();
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../copperpour-core/tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
                board.with_extension("kicad_sch"),
            )
            .unwrap();
            let executable = cli_fixture(dir.path(), &board);
            std::fs::write(
                dir.path().join("fixture-report.json"),
                include_str!("../../../copperpour-core/tests/fixtures/drc_ownership_j1.drc.json"),
            )
            .unwrap();
            let body = call(tool, &board, "", &executable, json!({})).await;
            assert_eq!(body["isError"], false, "{body}");
            assert!(body["ownership_diagnostic"].is_string(), "{body}");
            assert_eq!(
                body["violations"][0]["items"][0]["ownership_status"], "unavailable",
                "{body}"
            );
            assert_eq!(body["categories_not_reported"], json!([]), "{body}");
            assert_eq!(body["outcome"]["status"], "partial", "{body}");
            assert_eq!(body["outcome"]["completed"], 3, "{body}");
            assert_eq!(body["outcome"]["failed"], 0, "{body}");
        }
    }

    #[tokio::test]
    async fn malformed_drc_rows_cannot_claim_checked_coverage() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let report_path = dir.path().join("fixture-report.json");
            for (category, invalid) in [
                ("schematic_parity", Value::Null),
                (
                    "unconnected_items",
                    json!({"severity":"error","type":"unconnected","items":{}}),
                ),
                ("violations", Value::Null),
                (
                    "violations",
                    json!({"severity":"error","type":"clearance","items":[null]}),
                ),
                (
                    "violations",
                    json!({"severity":"wraning","type":"clearance","items":[]}),
                ),
            ] {
                let mut report =
                    json!({"violations":[],"unconnected_items":[],"schematic_parity":[]});
                report[category] =
                    json!([{"severity":"error","type":"same_category","items":[]}, invalid]);
                std::fs::write(&report_path, report.to_string()).unwrap();
                let body = call(tool, &board, "", &executable, json!({})).await;
                assert_eq!(body["isError"], true, "{body}");
                assert_eq!(body["error"]["kind"], "handler_error");
                assert!(body["message"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("no valid '{category}' array")));
                assert_eq!(body["outcome"]["status"], "failed");
                assert!(body.get("violations").is_none());
            }
        }
    }

    #[tokio::test]
    async fn malformed_ignored_checks_are_not_an_empty_list_or_complete_coverage() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
            board.with_extension("kicad_sch"),
        )
        .unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let raw = json!({
            "violations":[{"severity":"info","type":"clearance","items":[{"description":"item without UUID"}]}],
            "unconnected_items":[],
            "schematic_parity":[],
            "ignored_checks":[{"key":"silk_overlap"},null],
        });
        std::fs::write(dir.path().join("fixture-report.json"), raw.to_string()).unwrap();
        for tool in ["run_drc", "get_drc_violations"] {
            let body = call(tool, &board, "", &executable, json!({"severity":"info"})).await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(body["ignored_checks"], Value::Null);
            assert!(body["ignored_checks_diagnostic"].is_string());
            assert_eq!(body["outcome"]["status"], "partial");
            assert_eq!(body["outcome"]["completed"], 3);
            assert_eq!(
                body["violations"][0]["items"][0]["description"],
                "item without UUID"
            );
        }
        for (tool, drc) in readiness_drc_summaries(&board, &executable).await {
            assert_eq!(
                drc.get("ignored_checks"),
                Some(&Value::Null),
                "{tool}: {drc}"
            );
            assert!(
                drc["ignored_checks_diagnostic"].is_string(),
                "{tool}: {drc}"
            );
        }
    }

    #[tokio::test]
    async fn report_publication_does_not_truncate_a_hard_linked_board() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let output = dir.path().join("report.json");
            std::fs::hard_link(&board, &output).unwrap();
            let result = call(
                tool,
                &board,
                "",
                &executable,
                json!({"output":output.display().to_string()}),
            )
            .await;
            assert_eq!(result["isError"], false, "{result}");
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            let report: Value =
                serde_json::from_str(&std::fs::read_to_string(&output).unwrap()).unwrap();
            assert!(report["violations"].as_array().unwrap().is_empty());
        }
    }

    /// Requires a disposable, already-open KiCad 10 board, never a working design.
    #[tokio::test]
    #[ignore = "requires disposable live KiCad board and KICAD_API_SOCKET"]
    async fn live_drc_drops_deleted_via_uuid_after_refill_and_save() {
        let board = std::path::PathBuf::from(
            crate::app_dirs::env_var("LIVE_KICAD_BOARD").expect("disposable board path"),
        );
        let address = std::env::var("KICAD_API_SOCKET").expect("live IPC endpoint");
        let executable = std::path::PathBuf::from(
            crate::app_dirs::env_var("TEST_KICAD_CLI").expect("CLI executable"),
        );
        let run_drc_via = check_live_drc("run_drc", &board, &address, &executable).await;
        let export_via = check_live_drc("get_drc_violations", &board, &address, &executable).await;
        assert_ne!(
            run_drc_via, export_via,
            "distinct newly created stale via trials"
        );
    }

    async fn check_live_drc(tool: &str, board: &Path, address: &str, executable: &Path) -> String {
        let client = copperpour_ipc::KiCadIpcClient::new(address);
        client.find_open_board(board).unwrap();
        let net = client
            .get_nets()
            .unwrap()
            .into_iter()
            .find(|net| !net.name.is_empty())
            .expect("named net");
        client.add_via(&net.name, 100.0, 120.0, 0.4, 0.8).unwrap();
        client.save_board().unwrap();
        let saved = std::fs::read_to_string(board).unwrap();
        let tree = copperpour_sexp::parse_sexp(&saved).unwrap();
        let via = tree
            .find_all("via")
            .into_iter()
            .find(|node| {
                node.find("at")
                    .is_some_and(|at| at.get_f64(1) == Some(100.0) && at.get_f64(2) == Some(120.0))
            })
            .expect("created via");
        let uuid = via
            .find("uuid")
            .unwrap()
            .get(1)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        client.delete_items(vec![uuid.clone()]).unwrap();
        // Add an unfilled native copper zone as a second observable outcome:
        // a refill acknowledgement alone must not pass the live regression.
        let corners: Vec<_> = tree
            .find_all("gr_line")
            .into_iter()
            .filter(|node| {
                node.find("layer")
                    .and_then(|layer| layer.get(1))
                    .and_then(copperpour_sexp::SexpNode::as_str)
                    == Some("Edge.Cuts")
            })
            .flat_map(|node| [node.find("start"), node.find("end")])
            .flatten()
            .map(|point| (point.get_f64(1).unwrap(), point.get_f64(2).unwrap()))
            .collect();
        assert!(
            !corners.is_empty(),
            "native fixture must have a line-based board outline"
        );
        let left = corners.iter().map(|p| p.0).fold(f64::INFINITY, f64::min) + 0.5;
        let right = corners
            .iter()
            .map(|p| p.0)
            .fold(f64::NEG_INFINITY, f64::max)
            - 0.5;
        let top = corners.iter().map(|p| p.1).fold(f64::INFINITY, f64::min) + 0.5;
        let bottom = corners
            .iter()
            .map(|p| p.1)
            .fold(f64::NEG_INFINITY, f64::max)
            - 0.5;
        let points = [(left, top), (right, top), (right, bottom), (left, bottom)];
        let zone = copperpour_ipc::builders::build_zone(
            &copperpour_ipc::builders::ZoneSpec {
                layer: "F.Cu",
                net_name: &net.name,
                points: &points,
                clearance_mm: 0.3,
                min_thickness_mm: 0.25,
                name: "issue408-live-refill",
                priority: 1,
                connection: kiapi::board::types::ZoneConnectionStyle::ZcsFull,
                thermal_gap_mm: copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM,
                thermal_spoke_width_mm: copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM,
                island_mode: kiapi::board::types::IslandRemovalMode::IrmAlways,
                min_island_area_mm2: 0.0,
            },
            net.netcode,
        );
        assert!(!zone.filled && zone.filled_polygons.is_empty());
        let created = client
            .create_items_returning(vec![copperpour_ipc::builders::pack_any(
                &zone,
                "kiapi.board.types.Zone",
            )])
            .unwrap();
        let zone_id = created
            .iter()
            .map(|item| kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap())
            .next()
            .unwrap()
            .id
            .unwrap()
            .value;
        assert!(
            std::fs::read_to_string(board).unwrap().contains(&uuid),
            "deletion must still be unsaved for this regression"
        );
        let stale = call(
            tool,
            board,
            address,
            executable,
            json!({"severity":"info","limit":10000}),
        )
        .await;
        assert_eq!(stale["isError"], false, "{stale}");
        assert_eq!(stale["truncated"], false, "{stale}");
        assert_eq!(stale["source_evidence"]["board_state"], "saved_board");
        assert_eq!(stale["live_board_synced"], false);
        assert_eq!(
            stale["source_evidence"]["board_sha256"],
            sha256_hex(saved.as_bytes())
        );
        assert!(
            drc_findings_include(&stale, &uuid),
            "file-only control must actually report the stale UUID: {stale}"
        );
        let result = call(
            tool,
            board,
            address,
            executable,
            json!({"sync_live_board":true,"refill_zones":true,"severity":"info","limit":10000}),
        )
        .await;
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(result["truncated"], false, "{result}");
        assert_eq!(result["live_board_synced"], true);
        assert_eq!(result["zones_refilled"], true);
        assert_eq!(
            result["source_evidence"]["reason"],
            "live_board_saved_for_drc"
        );
        assert!(
            !drc_findings_include(&result, &uuid),
            "{tool}: deleted UUID survived synchronized DRC"
        );
        let persisted = std::fs::read_to_string(board).unwrap();
        assert!(!persisted.contains(&uuid));
        assert_eq!(
            result["source_evidence"]["board_sha256"],
            sha256_hex(persisted.as_bytes())
        );
        let saved_tree = copperpour_sexp::parse_sexp(&persisted).unwrap();
        let saved_zone = saved_tree
            .find_all("zone")
            .into_iter()
            .find(|zone| zone.find_str("uuid") == Some(zone_id.as_str()))
            .expect("exact newly created zone in saved snapshot");
        assert!(
            saved_zone.find("filled_polygon").is_some(),
            "the filled zone must persist"
        );
        let zones = client
            .get_items(kiapi::common::types::KiCadObjectType::KotPcbZone)
            .unwrap();
        let observed = zones
            .iter()
            .map(|item| kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap())
            .find(|zone| zone.id.as_ref().is_some_and(|id| id.value == zone_id))
            .expect("created zone");
        assert!(
            observed.filled && !observed.filled_polygons.is_empty(),
            "refill must actually compute copper"
        );
        eprintln!("{tool}: verified via removal and zone fill after synchronized DRC");
        client.delete_items(vec![zone_id]).unwrap();
        client.save_board().unwrap();
        uuid
    }

    fn drc_findings_include(result: &Value, uuid: &str) -> bool {
        result["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| {
                finding["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["uuid"] == uuid)
            })
    }

    #[tokio::test]
    async fn served_drc_never_overwrites_or_deletes_existing_drc_json() {
        for tool in ["run_drc", "get_drc_violations"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let existing_report = board.with_extension("drc.json");
            std::fs::write(&existing_report, b"OLD-REPORT").unwrap();
            let executable = cli_fixture(dir.path(), &board);

            let body = call(tool, &board, "", &executable, json!({})).await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(
                std::fs::read(&existing_report).unwrap(),
                b"OLD-REPORT",
                "{tool} must not overwrite or delete existing <board>.drc.json"
            );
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
