//! kicad-cli subprocess wrapper for KiCAD 10.
//!
//! All exports, ERC, DRC, and annotation operations shell out to kicad-cli.
//! This module provides a typed interface to those commands.
//!
//! VERIFIED against: kicad-cli from KiCAD 10.0 (C:\Program Files\KiCad\10.0\bin\kicad-cli.exe)
//! Commands validated: sch erc, sch export (bom/netlist/pdf/svg), pcb drc,
//!   pcb export (gerbers/drill/pdf/svg/step/vrml/pos/ipcd356/dxf/gencad/ipc2581/odb),
//!   pcb render

use super::subsheet::{self, RootPlot};
use anyhow::{Context, Result};
use copperpour_sexp::board::{ItemOwner, UuidIndexEntry};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;
use tracing::{debug, info, warn};

pub mod api_server;
pub mod downgrade;
pub mod gerber;
pub mod import;

const LOG_TARGET: &str = "copperpour_core::tools::cli";

/// Default timeout for long operations (export, ERC, DRC), in seconds.
pub const DEFAULT_LONG_TIMEOUT_SECS: u64 = 600;

/// Timeout for long operations, set once at startup from the `kicad_cli_timeout_seconds`
/// setting. A full DRC of a large board with creepage rules can need more than the default,
/// all the more on a loaded machine.
static LONG_TIMEOUT_SECS: AtomicU64 = AtomicU64::new(DEFAULT_LONG_TIMEOUT_SECS);

/// Set the timeout of long kicad-cli operations. Zero is read as one second: zero would fail
/// every call before kicad-cli could answer.
pub fn set_long_timeout(seconds: u64) {
    LONG_TIMEOUT_SECS.store(seconds.max(1), Ordering::Relaxed);
}

/// The timeout of long kicad-cli operations currently in force.
pub fn long_timeout() -> Duration {
    Duration::from_secs(LONG_TIMEOUT_SECS.load(Ordering::Relaxed))
}

fn cli_failure_diagnostics(stdout: &[u8], stderr: &[u8]) -> String {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let stdout = stdout.trim();
    let stderr = stderr.trim();

    match (stdout.is_empty(), stderr.is_empty()) {
        (false, false) => format!("stdout:\n{stdout}\nstderr:\n{stderr}"),
        (false, true) => format!("stdout:\n{stdout}"),
        (true, false) => format!("stderr:\n{stderr}"),
        (true, true) => "no diagnostic output".to_string(),
    }
}

// ─── Result Types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErcViolation {
    pub severity: String,
    pub description: String,
    /// KiCad's rule key (`"pin_to_pin"`, `"pin_not_connected"`, …). Stable,
    /// unlike the prose description beside it.
    pub rule: String,
    pub sheet: Option<String>,
    /// Every item the rule caught, in report order. A `pin_to_pin` violation
    /// always names two pins and the second is regularly the actionable one,
    /// so keeping only the first hid what explains the violation.
    pub items: Vec<ReportItem>,
}

/// Everything `run_erc` answers with: the violations, and what was done to
/// their coordinates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErcReport {
    pub violations: Vec<ErcViolation>,
    pub coordinates: ErcCoordinates,
}

/// What happened to the coordinates in an ERC report, and why.
///
/// KiCad's ERC *JSON* writer divided every `pos` by 100, from the release that
/// introduced it (8.0) through 10.0.6: it formatted schematic internal units
/// through `pcbIUScale` (1e6 IU/mm) where the text report used `schIUScale`
/// (1e4 IU/mm). Upstream fixed exactly that line in `6d8e1fe` for 10.0.7
/// ([kicad#25582]). `pcb drc` has its own writer and never shared the fault,
/// so the correction is scoped to this one reader (#541).
///
/// [kicad#25582]: https://gitlab.com/kicad/code/kicad/-/issues/25582
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErcCoordinates {
    pub status: ErcCoordinateStatus,
    /// The version that wrote this report, as the report itself states it.
    /// That is the binary which produced these numbers, which is what the
    /// classification needs — not whatever `kicad-cli --version` answers now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kicad_version: Option<String>,
    /// What every coordinate was multiplied by. Only set for `corrected`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale_applied: Option<f64>,
    pub reason: String,
}

/// Whether an ERC report's coordinates can be believed, after checking the
/// version that wrote them against the scaling defect described on
/// [`ErcCoordinates`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErcCoordinateStatus {
    /// A version proven affected wrote the report; every coordinate was
    /// multiplied back by 100.
    Corrected,
    /// A version with the upstream fix wrote it; the coordinates are KiCad's
    /// own, untouched.
    Verbatim,
    /// The writing version could not be classified, so no coordinate is
    /// reported as a location. KiCad's own numbers are kept in
    /// [`ReportItem::kicad_reported_pos`], unscaled, for diagnosis.
    Withheld,
}

/// One item involved in an ERC or DRC violation. Both reports use the same
/// item shape, so both parsers decode it the same way.
///
/// The four ownership fields are filled in by [`enrich_drc_items`] on the DRC
/// path only — ERC has no board to index — and every one of them serialises
/// away when it was never set, so the ERC response and any caller that ignores
/// them see exactly the shape they saw before (#413).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReportItem {
    pub description: String,
    pub pos: Option<ReportPos>,
    /// Absent rather than null when KiCad names no item id, which is the
    /// shape both the ERC and DRC responses have always had.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    /// The position exactly as KiCad wrote it, kept only when the ERC report's
    /// version could not be classified against the scaling defect and `pos`
    /// was therefore withheld. Never set on the DRC path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kicad_reported_pos: Option<ReportPos>,
    /// Whether ownership was resolved, and if not, why. Absent when ownership
    /// enrichment did not run at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_status: Option<OwnershipStatus>,
    /// The board node's head — `fp_circle`, `gr_line`, `pad`, `segment`, … —
    /// as the `.kicad_pcb` spells it. Only set when the item resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_kind: Option<String>,
    /// The resolved item's single `(layer …)`, when it names one. Only set
    /// when the item resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    /// Three states, which is why this is nested:
    ///
    /// - outer `None` — enrichment never ran (ERC, or the board could not be
    ///   re-read); the key is absent from the JSON entirely.
    /// - `Some(None)` — enrichment ran and could not resolve the item; the key
    ///   serialises as `"owner": null`, paired with an `ownership_status` that
    ///   says why.
    /// - `Some(Some(owner))` — resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Option<ItemOwner>>,
}

/// Why a DRC report item does or does not name an owner.
///
/// Only ever set from an exact UUID lookup against the saved board. There is
/// deliberately no "guessed" state: inferring ownership from a description
/// like `"Circle of J1"` is what this field exists to replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipStatus {
    /// The item's UUID was found in the board; `owner` names what owns it.
    Resolved,
    /// KiCad reported this item without a UUID, so there is nothing to look
    /// up. `owner` is null.
    UuidMissing,
    /// The item's UUID is not in the board Copperpour indexed — a stale report,
    /// or a board saved after the run. `owner` is null.
    NotFound,
    /// The same UUID appears on more than one board item, so file order cannot
    /// be used to choose an owner.
    Ambiguous,
    /// The board could not be reread or parsed, so no ownership lookup was
    /// possible.
    Unavailable,
}

impl ReportItem {
    /// Resolve this item against a board's UUID index, in place.
    ///
    /// Exact UUID match or nothing: an unmatched item is left explicitly
    /// unresolved rather than defaulted to `board`, because "we could not tell"
    /// and "the board owns it" lead to opposite repairs.
    fn resolve_ownership(&mut self, index: &HashMap<String, UuidIndexEntry>) {
        let Some(uuid) = self.uuid.as_deref() else {
            self.ownership_status = Some(OwnershipStatus::UuidMissing);
            self.owner = Some(None);
            return;
        };
        match index.get(uuid) {
            Some(UuidIndexEntry::Unique(identity)) => {
                self.ownership_status = Some(OwnershipStatus::Resolved);
                if self.description.is_empty() {
                    self.description = identity.describe();
                }
                self.item_kind = Some(identity.item_kind.clone());
                self.layer = identity.layer.clone();
                self.owner = Some(Some(identity.owner.clone()));
            }
            Some(UuidIndexEntry::Ambiguous) => {
                self.ownership_status = Some(OwnershipStatus::Ambiguous);
                self.owner = Some(None);
            }
            None => {
                self.ownership_status = Some(OwnershipStatus::NotFound);
                self.owner = Some(None);
            }
        }
    }

    /// Put an ERC coordinate back where it belongs, or withhold it, according
    /// to what the report's version is worth. The DRC path never calls this.
    ///
    /// The correction is rounded to nanometre-scale precision because
    /// `0.6985 × 100.0` is `69.85000000000001` in binary floating point, and a
    /// coordinate that reads as 12 decimals of a millimetre invites a caller
    /// to believe a precision KiCad never had: the schematic grid is 1e4 IU/mm.
    fn apply_erc_coordinates(&mut self, coordinates: &ErcCoordinates) {
        fn corrected(value: f64) -> f64 {
            const ROUND_TO: f64 = 1e6;
            (value * ERC_JSON_SCALE_CORRECTION * ROUND_TO).round() / ROUND_TO
        }

        match coordinates.status {
            ErcCoordinateStatus::Verbatim => {}
            ErcCoordinateStatus::Corrected => {
                if let Some(pos) = self.pos.as_mut() {
                    pos.x = corrected(pos.x);
                    pos.y = corrected(pos.y);
                }
            }
            ErcCoordinateStatus::Withheld => self.kicad_reported_pos = self.pos.take(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ReportPos {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrcViolation {
    pub severity: String,
    pub description: String,
    /// KiCad's rule key (`"silk_edge_clearance"`, `"clearance"`, …). This is
    /// what a caller needs to fix or waive the rule; the prose description
    /// alone is not addressable.
    pub rule: String,
    /// Where to look. KiCad reports one position per *involved item*, not one
    /// per violation, so this is the first item's — which is what the report
    /// used to try to read from a top-level `pos` field that does not exist,
    /// making every position `null`.
    pub pos: Option<ReportPos>,
    /// Every item the rule caught, in report order. The prose description of
    /// an `unconnected_items` violation is a constant, so the pads and the net
    /// its items name are the only record of what is unrouted — and two
    /// violations sharing a rule, a description and a first position differ
    /// nowhere else.
    pub items: Vec<ReportItem>,
    /// The comment stored with the project's DRC exclusion when KiCad reports
    /// the finding as excluded (`"excluded": true`, `include/rc_json_schema.h`),
    /// which it does only when asked for them ([`ExcludedFindings`]); empty for a
    /// finding a custom rule of severity `exclusion` excludes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusion_comment: Option<String>,
}

/// Everything `kicad-cli pcb drc` reports, not just the part this tool used to
/// read.
///
/// The JSON carries three sibling arrays. Only `violations` was read and
/// the other two were dropped, so a board with an unrouted net — which is what
/// `unconnected_items` is for — came back clean from every tool that gates on
/// DRC (#245).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrcReport {
    pub violations: Vec<DrcViolation>,
    /// `None` means this kicad-cli did not report the category at all, which
    /// is not the same as "there are none" and must not be rendered as zero.
    pub unconnected_items: Option<Vec<DrcViolation>>,
    /// `None` also when the parity test could not compare anything: kicad-cli
    /// writes an *empty* array when no schematic exists beside the board,
    /// which is not a checked zero (#516). `schematic_parity_diagnostic` says
    /// which of the two it was.
    pub schematic_parity: Option<Vec<DrcViolation>>,
    /// Why ownership enrichment was unavailable for this report. Absent when
    /// enrichment completed normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_diagnostic: Option<String>,
    /// Why `schematic_parity` is `None` although the parity test was requested:
    /// there was no schematic beside the board for kicad-cli to compare against.
    /// Absent when parity was checked, or when this kicad-cli never reported the
    /// category at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schematic_parity_diagnostic: Option<String>,
    /// True when this DRC ran with the project's `creepage` constraints
    /// removed (`skip_creepage`): creepage was NOT checked. Absent otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub creepage_skipped: bool,
    /// The checks this run had switched off (severity `ignore`), as KiCad
    /// lists them in the report. A check in here cannot appear among the
    /// findings however often the board breaks it, so "no violations" has to
    /// be read beside this list. `None` when the report carries no such list,
    /// which is not the same as "nothing is ignored".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignored_checks: Option<Vec<IgnoredCheck>>,
    /// A present list could not be decoded. An older report may omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignored_checks_diagnostic: Option<String>,
}

/// One entry of a DRC report's `ignored_checks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoredCheck {
    /// KiCad's check key: the word a violation carries as its rule and the
    /// project file's `rule_severities` uses.
    pub key: String,
    pub description: String,
}

impl DrcReport {
    /// Findings across every category, for a caller that just wants to know
    /// whether the board is clean.
    pub fn all(&self) -> impl Iterator<Item = &DrcViolation> {
        self.violations
            .iter()
            .chain(self.unconnected_items.iter().flatten())
            .chain(self.schematic_parity.iter().flatten())
    }

    /// Every finding across every category, mutably — the enrichment pass
    /// walks this so no category can be left behind (#413).
    fn all_mut(&mut self) -> impl Iterator<Item = &mut DrcViolation> {
        self.violations
            .iter_mut()
            .chain(self.unconnected_items.iter_mut().flatten())
            .chain(self.schematic_parity.iter_mut().flatten())
    }

    pub fn error_count(&self) -> usize {
        self.all().filter(|v| v.severity == "error").count()
    }

    /// Categories this kicad-cli did not report, by name. A gate that wants to
    /// fail closed needs to know its evidence was incomplete.
    pub fn missing_categories(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.unconnected_items.is_none() {
            missing.push("unconnected_items");
        }
        if self.schematic_parity.is_none() {
            missing.push("schematic_parity");
        }
        missing
    }

    fn mark_ownership_unavailable(&mut self, reason: String) {
        self.ownership_diagnostic = Some(reason);
        for item in self
            .all_mut()
            .flat_map(|violation| violation.items.iter_mut())
        {
            item.ownership_status = Some(OwnershipStatus::Unavailable);
            item.item_kind = None;
            item.layer = None;
            item.owner = Some(None);
        }
    }
}

// ─── KiCAD CLI Runner ─────────────────────────────────────────────────────────

/// Turn the configured `kicad_cli` value into something `Command::new` can
/// actually start.
///
/// Turn the configured `kicad_cli` value into something `Command::new` can
/// actually start.
///
/// The default configuration is the bare filename, and KiCad 10's installer
/// does not put `kicad-cli` on PATH, so on a stock Windows install every
/// kicad-cli-backed tool failed until the user hand-edited the config (#460).
/// #344 taught `kicad_install` where KiCad lives, but only the library
/// resolver asked it; this spawn path kept passing the raw string through,
/// which is why the failure reproduced on a build that already had #344.
///
/// Three cases, and they are deliberately not one:
///
/// - **Empty** means "no kicad-cli". It stays empty so the spawn fails with
///   the familiar error. Sixty-odd test fixtures rely on that sentinel, and a
///   user who blanks the value has said something, not nothing.
/// - **A bare name** (the default) is discovered: PATH first, then the known
///   install locations, via `kicad_install::find_cli`. This is the #460 fix.
/// - **An explicit path** is the user's decision and passes through untouched.
///   If it does not exist the spawn fails on *that* path, so a typo is
///   reported rather than quietly replaced by a different KiCad — running a
///   binary the user did not name and reporting its results as theirs is the
///   request-versus-result defect this project keeps finding elsewhere.
pub fn resolve_cli_executable(configured: &str) -> std::path::PathBuf {
    let configured = configured.trim();
    let path = std::path::PathBuf::from(configured);
    if configured.is_empty() || path.components().count() > 1 {
        return path;
    }
    match crate::kicad_install::find_cli(configured) {
        Some(found) => {
            if found.as_os_str() != configured {
                info!(target: LOG_TARGET, "kicad-cli resolved to {}", found.display());
            }
            found
        }
        None => path,
    }
}

/// What a kicad-cli run wrote. `stderr` is where KiCad states what it could
/// not do while still exiting 0 — the parity test's "Failed to fetch schematic
/// netlist" is one such statement — so a caller that must not mistake a silent
/// skip for a clean result reads it.
struct CliOutput {
    stdout: String,
    stderr: String,
}

#[derive(Debug, thiserror::Error)]
#[error("Failed to spawn kicad-cli: {configured}")]
pub struct CliSpawnError {
    configured: String,
    #[source]
    pub source: std::io::Error,
}

/// kicad-cli ran and exited unsuccessfully. `code` is `None` when it was
/// terminated by a signal.
#[derive(Debug, thiserror::Error)]
#[error("kicad-cli {termination}:\n{diagnostics}")]
pub struct CliExitError {
    pub code: Option<i32>,
    termination: String,
    diagnostics: String,
}

impl CliExitError {
    fn new(status: std::process::ExitStatus, stdout: &[u8], stderr: &[u8]) -> Self {
        Self {
            code: status.code(),
            termination: match status.code() {
                Some(code) => format!("exited with {code}"),
                None => format!("was terminated ({status})"),
            },
            diagnostics: cli_failure_diagnostics(stdout, stderr),
        }
    }

    /// Combined trimmed stdout/stderr captured when the command failed.
    pub fn diagnostics(&self) -> &str {
        &self.diagnostics
    }
}

/// kicad-cli exited 0 without creating the temporary JSON report file Copperpour
/// asked it to write. KiCad 10's ERC and DRC JSON report writers open
/// `std::ofstream` without checking whether it succeeded, so a sandboxed
/// `kicad-cli` with a private `/tmp` (for example Flatpak, Snap or a container)
/// or an unwritable temp directory can print success and exit 0 without writing
/// to the host path.
#[derive(Debug, thiserror::Error)]
#[error("kicad-cli exited 0 without creating the temporary {check} report at {}: {diagnostics}", .path.display())]
pub struct CliReportMissingError {
    pub check: &'static str,
    pub path: PathBuf,
    pub diagnostics: String,
}

async fn read_temporary_report(
    check: &'static str,
    path: &Path,
    output: &CliOutput,
) -> Result<String> {
    match tokio::fs::read_to_string(path).await {
        Ok(content) => Ok(content),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            Err(CliReportMissingError {
                check,
                path: path.to_path_buf(),
                diagnostics: cli_failure_diagnostics(
                    output.stdout.as_bytes(),
                    output.stderr.as_bytes(),
                ),
            }
            .into())
        }
        Err(source) => Err(anyhow::Error::new(source).context(format!(
            "failed to read temporary {check} report at {}",
            path.display()
        ))),
    }
}

/// kicad-cli's exit code when Gerber/Excellon PNG rendering fails (for example,
/// a file with no draw items).
pub const EXIT_GERBER_RENDER_FAILED: i32 = 2;

/// kicad-cli's `ERR_INVALID_INPUT_FILE`: it could not load the input file.
pub const EXIT_INVALID_INPUT_FILE: i32 = 3;

/// kicad-cli's `ERR_INVALID_OUTPUT_CONFLICT`: it could not prepare the output.
pub const EXIT_INVALID_OUTPUT_CONFLICT: i32 = 4;

/// Query `kicad-cli version` with throwaway settings, or with the user's own when
/// no temporary folder can be created (`use_throwaway_settings`).
pub async fn kicad_cli_version(cli: &str) -> Result<String> {
    Ok(run_cli(cli, &["version"], long_timeout())
        .await?
        .trim()
        .to_owned())
}

/// Whether `version` (as printed by `kicad-cli version`) is KiCad 11 or later.
pub fn is_kicad_11_or_later(version: &str) -> bool {
    parse_kicad_version(version).is_some_and(|(major, _, _)| major >= 11)
}

/// Run a kicad-cli command with arguments and capture stdout.
async fn run_cli(cli: &str, args: &[&str], timeout_dur: Duration) -> Result<String> {
    Ok(run_cli_captured(cli, args, timeout_dur).await?.stdout)
}

/// [`run_cli`], keeping stderr as well.
async fn run_cli_captured(cli: &str, args: &[&str], timeout_dur: Duration) -> Result<CliOutput> {
    info!(target: LOG_TARGET, "[BETA] kicad-cli {} {}", cli, args.join(" "));

    let exe = resolve_cli_executable(cli);
    let mut cmd = Command::new(&exe);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    // A timed-out call drops the child: kill it then, or kicad-cli keeps running, on every
    // core for a DRC, for a result nobody reads.
    cmd.kill_on_drop(true);
    // Any other command may need the user's settings, such as the library tables.
    // `gerber` writes gerbview/kicad config JSON into KICAD_CONFIG_HOME, so it
    // requires a throwaway directory to stay strictly read-only (#1894).
    let _settings = if args.first() == Some(&"gerber") {
        let settings = tempfile::tempdir()
            .context("create temporary KiCad settings directory for gerber command")?;
        cmd.env("KICAD_CONFIG_HOME", settings.path());
        Some(settings)
    } else if matches!(
        args,
        ["version"] | ["import", ..] | [_, "import" | "diff", ..]
    ) {
        // `diff` compares two files as they are, an import needs no user
        // settings, and both write settings files.
        crate::kicad_install::use_throwaway_settings(cmd.as_std_mut())
    } else {
        None
    };

    #[cfg(any(test, feature = "test-support"))]
    let spawned = test_support::spawn_cli(&mut cmd);
    #[cfg(not(any(test, feature = "test-support")))]
    let spawned = cmd.spawn();
    let child = spawned.map_err(|source| CliSpawnError {
        configured: cli.to_owned(),
        source,
    })?;

    let output = timeout(timeout_dur, child.wait_with_output())
        .await
        .with_context(|| format!("kicad-cli timed out after {:?}", timeout_dur))?
        .with_context(|| "kicad-cli process failed")?;

    if !output.stderr.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr.lines() {
            if line.contains("Error") || line.contains("error") {
                warn!(target: LOG_TARGET, "[BETA] kicad-cli: {}", line);
            } else {
                debug!(target: LOG_TARGET, "[BETA] kicad-cli stderr: {}", line);
            }
        }
    }

    if !output.status.success() {
        return Err(CliExitError::new(output.status, &output.stdout, &output.stderr).into());
    }

    Ok(CliOutput {
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

/// Run `kicad-cli <command> upgrade -o <output> <input>`, `command` being `sym`
/// or `fp`, into an `output` that must not exist yet, as kicad-cli refuses one
/// that does (`JobUpgrade`/`JobFpUpgrade`, ERR_INVALID_OUTPUT_CONFLICT).
/// `Ok(false)` when kicad-cli wrote nothing: it saves only a library holding
/// something older than its own format, and otherwise says "… library was not
/// updated" and exits 0.
pub async fn upgrade_library_into(
    cli: &str,
    command: &str,
    input: &Path,
    output: &Path,
) -> Result<bool> {
    let (input, output_arg) = (input.to_string_lossy(), output.to_string_lossy());
    run_cli_captured(
        cli,
        &[command, "upgrade", "-o", &output_arg, &input],
        long_timeout(),
    )
    .await?;
    Ok(output.exists())
}

/// kicad-cli's `ERR_RC_VIOLATIONS`: `diff` ran and found differences.
const EXIT_DIFFERENCES: i32 = 5;

/// Run `kicad-cli <command> diff` of KiCad 11 into `output`, `command` being
/// `pcb`, `sch`, `sym` or `fp`. Returns whether KiCad found differences.
pub async fn diff(
    cli: &str,
    command: &str,
    before: &Path,
    after: &Path,
    format: &str,
    output: &Path,
) -> Result<bool> {
    let [before, after, output] = [before, after, output].map(Path::to_string_lossy);
    let args = [
        command, "diff", "--format", format, "-o", &output, &before, &after,
    ];
    match run_cli(cli, &args, long_timeout()).await {
        Ok(_) => Ok(false),
        Err(error)
            if error
                .downcast_ref::<CliExitError>()
                .is_some_and(|exit| exit.code == Some(EXIT_DIFFERENCES)) =>
        {
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

/// An export command returning success is necessary but not sufficient: KiCad
/// can exit successfully without creating the path a caller asked for. Every
/// path Copperpour reports as an artifact passes this check first (#252).
async fn verify_nonempty_file(path: &Path, artifact: &str) -> Result<u64> {
    let metadata = tokio::fs::metadata(path).await.with_context(|| {
        format!(
            "{artifact} export reported success but did not create {}",
            path.display()
        )
    })?;
    if !metadata.is_file() {
        anyhow::bail!(
            "{artifact} export reported success but {} is not a file",
            path.display()
        );
    }
    if metadata.len() == 0 {
        anyhow::bail!(
            "{artifact} export reported success but created an empty file at {}",
            path.display()
        );
    }
    Ok(metadata.len())
}

fn export_staging_dir(destination: &Path) -> Result<tempfile::TempDir> {
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    staging_dir_in(parent)
}

fn staging_dir_in(parent: &Path) -> Result<tempfile::TempDir> {
    std::fs::create_dir_all(parent)?;
    tempfile::Builder::new()
        .prefix(".copperpour-export-")
        .tempdir_in(parent)
        .context("failed to create an export staging directory")
}

/// An empty directory beside `output`, for an export put together from several
/// of KiCad's files. An `output` that no file can be written to is an error that
/// [`super::cli_refusal::output_refusal`] explains, before KiCad has run.
pub fn staging_for(output: &Path, artifact: &str) -> Result<tempfile::TempDir> {
    let missing_name = "export output path has no file name";
    Ok(StagedSingleFile::prepare(output, artifact, missing_name)?._staging)
}

/// An export's output path names a directory where it must name a file.
#[derive(Debug, thiserror::Error)]
#[error("{artifact} output path must name a file, not a directory: {}", .destination.display())]
pub struct OutputNotAFileError {
    artifact: String,
    destination: PathBuf,
}

/// The finished export could not be moved to its output path. A file already
/// there is unchanged.
#[derive(Debug, thiserror::Error)]
#[error("cannot write the finished export to {}: {cause}", .destination.display())]
pub struct OutputReplaceError {
    destination: PathBuf,
    cause: std::io::Error,
}

impl OutputReplaceError {
    /// Whether another program holds the file, or its permissions forbid the
    /// move.
    pub fn is_held_or_denied(&self) -> bool {
        self.cause.kind() == std::io::ErrorKind::PermissionDenied || is_held(&self.cause)
    }
}

/// Whether another program holds the file open, on Windows. Rust has no
/// `ErrorKind` for a sharing violation.
pub(super) fn is_held(error: &std::io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    cfg!(windows) && error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
}

fn ensure_file_destination(destination: &Path, artifact: &str) -> Result<()> {
    if destination.is_dir()
        || destination
            .as_os_str()
            .to_string_lossy()
            .ends_with(['/', '\\'])
    {
        return Err(OutputNotAFileError {
            artifact: artifact.to_owned(),
            destination: destination.to_path_buf(),
        }
        .into());
    }
    Ok(())
}

/// Rename `staged` over `destination`. Windows refuses to replace a read-only
/// file, so clear that attribute first, as deleting it would, and set it again
/// if the rename still fails. This blocks: a cancelled call must not stop
/// between those steps.
fn replace_file(staged: &Path, destination: &Path) -> std::io::Result<()> {
    let renamed = std::fs::rename(staged, destination);
    #[cfg(windows)]
    if let Err(error) = &renamed
        && error.kind() == std::io::ErrorKind::PermissionDenied
        && let Ok(metadata) = std::fs::metadata(destination)
        && metadata.is_file()
        && metadata.permissions().readonly()
    {
        let read_only = metadata.permissions();
        let mut writable = read_only.clone();
        #[allow(clippy::permissions_set_readonly_false)] // Windows only
        writable.set_readonly(false);
        std::fs::set_permissions(destination, writable)?;
        let retried = std::fs::rename(staged, destination);
        if retried.is_err() {
            let _ = std::fs::set_permissions(destination, read_only);
        }
        return retried;
    }
    renamed
}

/// Publish a verified artifact without letting a stale destination stand in
/// for output from the current command. The staging directory is a sibling of
/// the destination, so the rename stays on the same filesystem and replaces a
/// previous file in one step: until then that file is untouched, and there is
/// no backup to lose.
async fn publish_verified_file(staged: &Path, destination: &Path, artifact: &str) -> Result<u64> {
    ensure_file_destination(destination, artifact)?;
    let size = verify_nonempty_file(staged, artifact).await?;
    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let (from, to) = (staged.to_owned(), destination.to_owned());
    tokio::task::spawn_blocking(move || replace_file(&from, &to))
        .await?
        .map_err(|cause| OutputReplaceError {
            destination: destination.to_owned(),
            cause,
        })?;
    Ok(size)
}

struct StagedSingleFile<'a> {
    _staging: tempfile::TempDir,
    path: PathBuf,
    destination: &'a Path,
    artifact: &'a str,
}

impl<'a> StagedSingleFile<'a> {
    fn new(
        destination: &'a Path,
        artifact: &'a str,
        missing_name_context: &'static str,
    ) -> Result<Self> {
        let staging = export_staging_dir(destination)?;
        let path = staging
            .path()
            .join(destination.file_name().context(missing_name_context)?);
        Ok(Self {
            _staging: staging,
            path,
            destination,
            artifact,
        })
    }

    /// [`Self::new`] for an `output` the caller chose: a directory is an
    /// [`OutputNotAFileError`], and a staging directory that cannot be created
    /// beside it, or a file name the filesystem refuses there, has an
    /// [`OutputPreparationError`].
    fn prepare(
        output: &'a Path,
        artifact: &'a str,
        missing_name_context: &'static str,
    ) -> Result<Self> {
        ensure_file_destination(output, artifact)?;
        let prepared = Self::new(output, artifact, missing_name_context).and_then(|staged| {
            std::fs::File::create(&staged.path)?;
            std::fs::remove_file(&staged.path)?;
            Ok(staged)
        });
        prepared.map_err(|error| {
            let context = OutputPreparationError {
                output: output.to_owned(),
                cause: format!("{error:#}"),
            };
            error.context(context)
        })
    }

    async fn run_and_publish(&self, cli: &str, args: &[&str]) -> Result<()> {
        run_cli(cli, args, long_timeout()).await?;
        publish_verified_file(&self.path, self.destination, self.artifact).await?;
        Ok(())
    }
}

/// Check that `output` can take a file, before the work of making it. Fails
/// with the errors `output_refusal` explains, and leaves nothing behind but a
/// missing folder it creates.
pub fn check_output(output: &Path, artifact: &str) -> Result<()> {
    StagedSingleFile::prepare(output, artifact, "output has no file name").map(drop)
}

/// Publish generated bytes through the same verified, replacement-safe boundary
/// used by kicad-cli exports. Vendor adapters use this after structurally
/// translating a native KiCad artifact in memory.
pub async fn publish_verified_bytes(output: &Path, bytes: &[u8], artifact: &str) -> Result<()> {
    let staging = export_staging_dir(output)?;
    let staged = staging
        .path()
        .join(output.file_name().context("output has no file name")?);
    tokio::fs::write(&staged, bytes).await?;
    publish_verified_file(&staged, output, artifact).await?;
    Ok(())
}

async fn publish_verified_files(
    staged_files: &[PathBuf],
    output_dir: &Path,
    artifact: &str,
) -> Result<Vec<PathBuf>> {
    // Preflight every staged file and every mapped destination before
    // publishing the first file, so a directory collision on a later sheet or
    // plot leaves earlier destinations untouched.
    let mut destinations = Vec::with_capacity(staged_files.len());
    for staged in staged_files {
        verify_nonempty_file(staged, artifact).await?;
        let file_name = staged
            .file_name()
            .context("export produced a path without a file name")?;
        let destination = output_dir.join(file_name);
        ensure_file_destination(&destination, artifact)?;
        destinations.push((staged, destination));
    }

    let mut published = Vec::with_capacity(destinations.len());
    for (staged, destination) in destinations {
        publish_verified_file(staged, &destination, artifact).await?;
        published.push(destination);
    }
    Ok(published)
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use super::*;

    // Linux returns ETXTBSY (errno 26) when a parallel test forks while a
    // freshly written fake CLI still has a writer inherited across the fork.
    // Production never executes a file it just created, so keep this bounded
    // mitigation inside test support rather than hiding real kicad-cli errors.
    const ETXTBSY_RAW_OS_ERROR: i32 = 26;
    const TEST_CLI_SPAWN_ATTEMPTS: usize = 5;
    const TEST_CLI_SPAWN_RETRY_DELAY: Duration = Duration::from_millis(10);

    fn spawn_with_executable_busy_retry<T>(
        mut spawn: impl FnMut() -> std::io::Result<T>,
        mut pause: impl FnMut(Duration),
    ) -> std::io::Result<T> {
        for attempt in 1..=TEST_CLI_SPAWN_ATTEMPTS {
            match spawn() {
                Err(error)
                    if error.raw_os_error() == Some(ETXTBSY_RAW_OS_ERROR)
                        && attempt < TEST_CLI_SPAWN_ATTEMPTS =>
                {
                    pause(TEST_CLI_SPAWN_RETRY_DELAY);
                }
                result => return result,
            }
        }
        unreachable!("the final spawn attempt always returns")
    }

    pub fn spawn_cli(cmd: &mut Command) -> std::io::Result<tokio::process::Child> {
        spawn_with_executable_busy_retry(|| cmd.spawn(), std::thread::sleep)
    }

    pub fn write_script(dir: &Path, stem: &str, unix_body: &str, windows_body: &str) -> PathBuf {
        #[cfg(windows)]
        let path = dir.join(format!("{stem}.cmd"));
        #[cfg(not(windows))]
        let path = dir.join(stem);

        #[cfg(windows)]
        {
            let _ = unix_body;
            std::fs::write(&path, windows_body).unwrap();
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = windows_body;
            std::fs::write(&path, unix_body).unwrap();
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&path, permissions).unwrap();
        }
        path
    }

    pub fn noop_cli(dir: &Path) -> PathBuf {
        write_script(
            dir,
            "fake-kicad-cli",
            "#!/bin/sh\nexit 0\n",
            "@exit /b 0\r\n",
        )
    }

    pub fn schematic_only_cli(dir: &Path) -> PathBuf {
        write_script(
            dir,
            "fake-kicad-cli",
            "#!/bin/sh\nif [ \"$1\" = \"sch\" ]; then\n  while [ \"$#\" -gt 0 ]; do\n    if [ \"$1\" = \"--output\" ]; then\n      shift\n      printf '%s' 'PDF-test' > \"$1\"\n      break\n    fi\n    shift\n  done\nfi\nexit 0\n",
            "@echo off\r\nif not \"%1\"==\"sch\" exit /b 0\r\n:loop\r\nif \"%1\"==\"\" goto done\r\nif not \"%1\"==\"--output\" goto next\r\nshift\r\necho PDF-test>\"%1\"\r\ngoto done\r\n:next\r\nshift\r\ngoto loop\r\n:done\r\nexit /b 0\r\n",
        )
    }

    #[tokio::test]
    async fn cli_failure_preserves_exit_code_and_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let cli = write_script(
            dir.path(),
            "fake-kicad-cli",
            "#!/bin/sh\nprintf 'fake failure\\n' >&2\nexit 3\n",
            "@echo off\r\necho fake failure 1>&2\r\nexit /b 3\r\n",
        );

        let error = run_cli(cli.to_str().unwrap(), &[], Duration::from_secs(5))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "kicad-cli exited with 3:\nstderr:\nfake failure"
        );
    }

    #[test]
    fn fake_cli_spawn_retries_only_executable_busy_errors() {
        let mut attempts = 0;
        let mut pauses = Vec::new();
        let result = spawn_with_executable_busy_retry(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(std::io::Error::from_raw_os_error(26))
                } else {
                    Ok("spawned")
                }
            },
            |delay| pauses.push(delay),
        );

        assert_eq!(result.unwrap(), "spawned");
        assert_eq!(attempts, 3);
        assert_eq!(pauses.len(), 2);

        let mut other_attempts = 0;
        let other_error = spawn_with_executable_busy_retry(
            || -> std::io::Result<()> {
                other_attempts += 1;
                Err(std::io::Error::from_raw_os_error(2))
            },
            |_| panic!("non-ETXTBSY errors must not be retried"),
        )
        .unwrap_err();
        assert_eq!(other_error.raw_os_error(), Some(2));
        assert_eq!(other_attempts, 1);

        let mut busy_attempts = 0;
        let mut busy_pauses = 0;
        let busy_error = spawn_with_executable_busy_retry(
            || -> std::io::Result<()> {
                busy_attempts += 1;
                Err(std::io::Error::from_raw_os_error(ETXTBSY_RAW_OS_ERROR))
            },
            |_| busy_pauses += 1,
        )
        .unwrap_err();
        assert_eq!(busy_error.raw_os_error(), Some(ETXTBSY_RAW_OS_ERROR));
        assert_eq!(busy_attempts, TEST_CLI_SPAWN_ATTEMPTS);
        assert_eq!(busy_pauses, TEST_CLI_SPAWN_ATTEMPTS - 1);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn fake_cli_spawn_survives_a_real_executable_busy_window() {
        let dir = tempfile::tempdir().unwrap();
        let cli = write_script(
            dir.path(),
            "temporarily-busy-kicad-cli",
            "#!/bin/sh\nprintf 'ready'\n",
            "",
        );
        let writer = std::fs::OpenOptions::new().write(true).open(&cli).unwrap();
        let release_writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            drop(writer);
        });

        let output = run_cli(cli.to_str().unwrap(), &[], Duration::from_secs(1))
            .await
            .expect("the fake CLI should start after the inherited writer closes");
        release_writer.join().unwrap();

        assert_eq!(output, "ready");
    }

    /// The state `ps` reports for `pid`, or `None` once the process is gone.
    #[cfg(unix)]
    #[cfg(test)]
    pub(super) fn process_state(pid: &str) -> Option<String> {
        let out = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !state.is_empty()).then_some(state)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timed_out_cli_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        // `exec` so the PID written is the process left running, not a shell around it.
        let cli = write_script(
            dir.path(),
            "hung-kicad-cli",
            "#!/bin/sh\necho $$ > \"$1\"\nexec sleep 30\n",
            "",
        );

        let error = run_cli_captured(
            cli.to_str().unwrap(),
            &[pid_file.to_str().unwrap()],
            Duration::from_secs(1),
        )
        .await
        .err()
        .expect("a CLI that outlives the timeout must fail the call");
        assert!(
            format!("{error:#}").contains("timed out"),
            "unexpected error: {error:#}"
        );

        let pid = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .to_string();
        // SIGKILL is sent when the timed-out future drops the child; the process may stay a
        // zombie until tokio reaps it, which no longer runs anything.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut state = process_state(&pid);
        while state.as_deref().is_some_and(|s| !s.starts_with('Z'))
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
            state = process_state(&pid);
        }
        if state.as_deref().is_some_and(|s| !s.starts_with('Z')) {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid])
                .status();
            panic!("kicad-cli {pid} is still running after the timeout (state {state:?})");
        }
    }
}

// ─── ERC ─────────────────────────────────────────────────────────────────────

/// Ratio between KiCad's PCB and schematic internal-unit scales — 1e6 against
/// 1e4 IU/mm — which is exactly what the defective ERC JSON writer divided
/// every coordinate by.
const ERC_JSON_SCALE_CORRECTION: f64 = 100.0;

/// First KiCad release whose ERC JSON writer reports true coordinates.
const ERC_JSON_SCALE_FIXED_IN: (u64, u64, u64) = (10, 0, 7);

/// KiCad's development branches carry minor version 99 — 10.99.0 is the work
/// toward 11.0. Only the branch whose major matches the fixed release is
/// undatable: the fix reached master and the 10.0 branch on the same day, so a
/// 10.99 nightly may sit on either side of it. Every other development branch
/// is wholly before or wholly after, and its version orders like any other.
const KICAD_DEVELOPMENT_MINOR: u64 = 99;

/// Run ERC on a schematic and return parsed violations.
/// KiCAD 10: `sch erc --output <path> --format json <input>`
pub async fn run_erc(cli: &str, schematic: &Path) -> Result<ErcReport> {
    run_erc_with_temp_root(cli, schematic, None).await
}

pub async fn run_erc_strict(
    cli: &str,
    schematic: &Path,
    expected_paths: &std::collections::BTreeSet<String>,
) -> Result<ErcReport> {
    run_erc_with_decoder(cli, schematic, None, |raw| {
        // parse_erc_json refuses a report without sheets, or a sheet
        // without violations, before either is read here.
        let report = parse_erc_json(raw)?;
        let sheets = raw["sheets"].as_array().map(Vec::as_slice).unwrap_or_default();
        {
            let observed = sheets.iter().filter_map(|sheet| {
                sheet["uuid_path"].as_str().map(|path| path.trim_end_matches('/'))
            }).collect::<std::collections::BTreeSet<_>>();
            anyhow::ensure!(
                sheets.len() == expected_paths.len() && observed.into_iter().eq(expected_paths.iter().map(String::as_str)),
                "KiCad ERC did not cover every project sheet instance (multi-root projects need KiCad 10.0.7 or newer)"
            );
        }
        for sheet in sheets {
            let violations = sheet["violations"].as_array().map(Vec::as_slice);
            for violation in violations.unwrap_or_default() {
                anyhow::ensure!(
                    ["type", "severity"].iter().all(|key| violation[key].as_str().is_some_and(|s| !s.is_empty()))
                        && violation["items"].as_array().is_some_and(|items|
                            !items.is_empty() && items.iter().all(serde_json::Value::is_object)
                        ),
                    "Malformed ERC violation identity"
                );
            }
        }
        Ok(report)
    }).await
}

async fn run_erc_with_temp_root(
    cli: &str,
    schematic: &Path,
    temp_root: Option<&Path>,
) -> Result<ErcReport> {
    run_erc_with_decoder(cli, schematic, temp_root, parse_erc_json).await
}

async fn run_erc_with_decoder(
    cli: &str,
    schematic: &Path,
    temp_root: Option<&Path>,
    decode: impl FnOnce(&serde_json::Value) -> Result<ErcReport>,
) -> Result<ErcReport> {
    let report_dir = match temp_root {
        Some(root) => tempfile::Builder::new()
            .prefix("copperpour-erc-")
            .tempdir_in(root),
        None => tempfile::Builder::new().prefix("copperpour-erc-").tempdir(),
    }
    .context("failed to create temporary ERC report directory")?;
    let out_path = report_dir.path().join("report.json");

    let operation = async {
        let args = [
            "sch",
            "erc",
            "--output",
            out_path
                .to_str()
                .context("temporary ERC path is not UTF-8")?,
            "--format",
            "json",
            // kicad-cli defaults to millimetres, but the response states the
            // unit, so it is pinned here rather than inherited.
            "--units",
            "mm",
            schematic.to_str().context("schematic path is not UTF-8")?,
        ];
        let output = run_cli_captured(cli, &args, long_timeout()).await?;

        let json_str = read_temporary_report("ERC", &out_path, &output).await?;
        let raw: serde_json::Value =
            serde_json::from_str(&json_str).context("kicad-cli's ERC report is not valid JSON")?;
        decode(&raw)
    }
    .await;

    let cleanup = report_dir
        .close()
        .context("failed to clean up temporary ERC report directory");
    match (operation, cleanup) {
        (Ok(violations), Ok(())) => Ok(violations),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(cleanup_error)) => Err(cleanup_error),
        (Err(operation_error), Err(cleanup_error)) => Err(operation_error.context(format!(
            "also failed to clean up the temporary ERC report: {cleanup_error:#}"
        ))),
    }
}

/// Decide what the coordinates of a report written by `kicad_version` are
/// worth. A version that cannot be placed on either side of the upstream fix
/// yields `Withheld`: a coordinate that may be off by 100× cannot be told from
/// a true one by the caller, so none is offered.
fn classify_erc_coordinates(kicad_version: Option<&str>) -> ErcCoordinates {
    let (fixed_major, fixed_minor, fixed_patch) = ERC_JSON_SCALE_FIXED_IN;
    let fixed_in = format!("{fixed_major}.{fixed_minor}.{fixed_patch}");
    // Every withheld reason ends the same way, because the caller's next move
    // is the same whichever way the version defeated the check.
    let withheld = |cause: String| ErcCoordinates {
        status: ErcCoordinateStatus::Withheld,
        kicad_version: kicad_version.map(String::from),
        scale_applied: None,
        reason: format!(
            "{cause} Coordinates are in kicad_reported_x/kicad_reported_y, exactly as KiCad \
             wrote them, and may be {ERC_JSON_SCALE_CORRECTION}× too small."
        ),
    };

    let Some(version) = kicad_version else {
        return withheld(format!(
            "The ERC report names no kicad_version, so it cannot be placed against the \
             coordinate scaling defect KiCad fixed in {fixed_in} (kicad#25582)."
        ));
    };
    let Some((major, minor, patch)) = parse_kicad_version(version) else {
        return withheld(format!(
            "The ERC report's kicad_version '{version}' is not a major.minor.patch version, so \
             it cannot be placed against the coordinate scaling defect KiCad fixed in \
             {fixed_in} (kicad#25582)."
        ));
    };
    if (major, minor) == (fixed_major, KICAD_DEVELOPMENT_MINOR) {
        return withheld(format!(
            "KiCad {version} is a development build of the branch the fix for the ERC coordinate \
             scaling defect (kicad#25582) landed on mid-cycle, so the version cannot say whether \
             this build predates it."
        ));
    }

    let kicad_version = Some(version.to_string());
    if (major, minor, patch) < ERC_JSON_SCALE_FIXED_IN {
        ErcCoordinates {
            status: ErcCoordinateStatus::Corrected,
            kicad_version,
            scale_applied: Some(ERC_JSON_SCALE_CORRECTION),
            reason: format!(
                "KiCad {version} writes every ERC JSON coordinate at 1/{ERC_JSON_SCALE_CORRECTION} \
                 of its true value (kicad#25582, fixed in {fixed_in}); Copperpour multiplied it \
                 back. A length quoted inside KiCad's own violation text is scaled the same way \
                 and is left as KiCad wrote it."
            ),
        }
    } else {
        ErcCoordinates {
            status: ErcCoordinateStatus::Verbatim,
            kicad_version,
            scale_applied: None,
            reason: format!(
                "KiCad {version} carries the fix for the ERC JSON coordinate scaling defect \
                 (kicad#25582, fixed in {fixed_in}), so its coordinates are passed through \
                 unchanged."
            ),
        }
    }
}

/// Read KiCad's `major.minor.patch` version, which is how both the ERC and DRC
/// reports spell the version that wrote them. Anything else is no version:
/// guessing at a shape KiCad does not write would be guessing at the fix
/// boundary too.
fn parse_kicad_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    let mut next = || {
        parts
            .next()
            .filter(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|part| part.parse::<u64>().ok())
    };
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// Decode `kicad-cli sch erc --format json`.
///
/// A report Copperpour does not recognise is an error, never an empty list. Zero
/// violations is what a clean schematic looks like, so a missing `sheets`
/// array, an empty one, or a sheet without a `violations` array would each
/// read as "ERC passed" (#581). kicad-cli writes all three for every
/// schematic — a blank sheet still reports its root with `"violations": []`
/// (measured on 10.0.5) — so their absence means this is not an ERC report.
/// `parse_drc_report` makes the same decision for DRC. Fields the schema
/// leaves optional (`items`, `pos`, `uuid`, `kicad_version`) stay optional.
pub fn parse_erc_json(raw: &serde_json::Value) -> Result<ErcReport> {
    // KiCAD's ERC report (https://schemas.kicad.org/erc.v1.json) nests
    // violations per sheet — { "sheets": [ { "path": …, "violations": […] } ] }
    // — with positions on the affected items. There is no top-level
    // "violations" key (that's the DRC report's shape), so reading one here
    // silently returned zero violations for every schematic (#31).
    let sheets = raw
        .get("sheets")
        .and_then(|s| s.as_array())
        .with_context(|| {
            format!(
                "ERC report has no 'sheets' array; kicad-cli did not produce an ERC report ({})",
                describe_report_root(raw)
            )
        })?;
    if sheets.is_empty() {
        anyhow::bail!(
            "ERC report lists no sheets, so nothing was checked; kicad-cli reports at least the \
             root sheet for every schematic"
        );
    }
    let coordinates = classify_erc_coordinates(raw.get("kicad_version").and_then(|v| v.as_str()));

    let mut out = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        let sheet_path = sheet.get("path").and_then(|p| p.as_str()).map(String::from);
        let violations = sheet
            .get("violations")
            .and_then(|v| v.as_array())
            .with_context(|| {
                let which = match &sheet_path {
                    Some(path) => format!("'{path}'"),
                    None => format!("#{index}"),
                };
                format!(
                    "ERC report sheet {which} has no 'violations' array, so its result is unknown"
                )
            })?;
        for v in violations {
            let items: Vec<ReportItem> = v
                .get("items")
                .and_then(|i| i.as_array())
                .map(|items| {
                    items
                        .iter()
                        .map(|item| {
                            let mut item = parse_report_item(item);
                            item.apply_erc_coordinates(&coordinates);
                            item
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut description = v["description"].as_str().unwrap_or("").to_string();
            // The per-item description names the offender ("Symbol R1 Pin 1…")
            // — without it "Pin not connected" is unactionable.
            if let Some(detail) = items
                .first()
                .map(|item| item.description.as_str())
                .filter(|detail| !detail.is_empty())
            {
                description = format!("{}: {}", description, detail);
            }
            out.push(ErcViolation {
                severity: v["severity"].as_str().unwrap_or("error").to_string(),
                description,
                rule: v["type"].as_str().unwrap_or("").to_string(),
                sheet: sheet_path.clone(),
                items,
            });
        }
    }
    Ok(ErcReport {
        violations: out,
        coordinates,
    })
}

/// What the top of an unrecognised report looks like, for the refusal.
fn describe_report_root(raw: &serde_json::Value) -> String {
    match raw.as_object() {
        Some(object) if object.is_empty() => "the document is an empty object".to_string(),
        Some(object) => format!(
            "top-level keys: {}",
            object.keys().cloned().collect::<Vec<_>>().join(", ")
        ),
        None => "the document root is not an object".to_string(),
    }
}

/// Decode one item of an ERC or DRC violation — the two reports spell it the
/// same way.
fn parse_report_item(item: &serde_json::Value) -> ReportItem {
    ReportItem {
        description: item["description"].as_str().unwrap_or("").to_string(),
        pos: parse_item_pos(item),
        uuid: item["uuid"].as_str().map(String::from),
        // Set on the ERC path only, by `apply_erc_coordinates`, and only when
        // the report's version left `pos` unusable.
        kicad_reported_pos: None,
        // Filled in on the DRC path by `enrich_drc_items`; ERC leaves them
        // unset and they serialise away.
        ownership_status: None,
        item_kind: None,
        layer: None,
        owner: None,
    }
}

fn parse_item_pos(item: &serde_json::Value) -> Option<ReportPos> {
    let pos = item.get("pos")?;
    Some(ReportPos {
        x: pos["x"].as_f64()?,
        y: pos["y"].as_f64()?,
    })
}

// ─── DRC ─────────────────────────────────────────────────────────────────────

/// What a DRC report does with the findings the project's DRC exclusions, or a
/// custom rule of severity `exclusion`, exclude. A reported one has an
/// `exclusion_comment`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExcludedFindings {
    /// Leaves them out, and says nothing of them: KiCad's own default.
    Omit,
    /// Reports them and no others.
    Only,
    /// Reports them among the others.
    Include,
    /// As [`Self::Include`], and reports each error of a track: KiCad
    /// otherwise stops at a track's first, and which one that is depends on the
    /// copper around it.
    IncludeWithEachTrackError,
}

/// Run DRC on a PCB and return parsed violations.
/// KiCAD 10: `pcb drc --output <path> --format json --schematic-parity
/// [--refill-zones] <input>`
pub async fn run_drc(cli: &str, pcb: &Path, refill_zones: bool) -> Result<DrcReport> {
    run_drc_with(cli, pcb, refill_zones, false, false).await
}

/// [`run_drc`], optionally without the project's `creepage` constraints.
///
/// KiCad 10 checks creepage single-threaded over every net pair and copper
/// layer; one conditional `(constraint creepage …)` makes a 4-layer board's
/// DRC take 20+ minutes instead of seconds. With `skip_creepage`, kicad-cli
/// runs on a view of the project directory (symbolic links to every entry)
/// whose `.kicad_dru` has those constraints removed, so every other rule,
/// the schematic for parity and the libraries stay exactly the project's. The
/// source project is never modified. The report says `creepage_skipped`.
/// Nothing changes when the project has no creepage constraint, or on a
/// platform without symbolic links (the full DRC runs).
///
/// With `excluded_only`, the report holds only the findings the project's DRC
/// exclusions or a custom rule of severity `exclusion` exclude, each with its
/// `exclusion_comment`, and no others.
pub async fn run_drc_with(
    cli: &str,
    pcb: &Path,
    refill_zones: bool,
    skip_creepage: bool,
    excluded_only: bool,
) -> Result<DrcReport> {
    let view = if skip_creepage {
        creepage_free_view(pcb)?
    } else {
        None
    };
    let checked_pcb = view
        .as_ref()
        .map_or_else(|| pcb.to_path_buf(), |(_, path)| path.clone());
    let mut report = run_drc_checking(
        cli,
        pcb,
        &checked_pcb,
        pcb,
        refill_zones,
        if excluded_only {
            ExcludedFindings::Only
        } else {
            ExcludedFindings::Omit
        },
        true,
    )
    .await?;
    report.creepage_skipped = view.is_some();
    drop(view);
    Ok(report)
}

/// [`run_drc`] on `candidate`, a board written outside its project, under the
/// rules of `project_board`'s project.
///
/// kicad-cli takes the project, and with it the netclasses of `.kicad_pro`
/// and the custom rules of `.kicad_dru`, from the files named like the board
/// it checks. A candidate is a new file, usually elsewhere and under another
/// name, so on its own it is checked against KiCad's defaults (#312). Here
/// kicad-cli runs on a temporary view of the source project's directory
/// (symbolic links to every entry) in which the board under the source
/// board's name is the candidate: the project's netclasses, custom rules and
/// schematic (for parity) apply, and nothing in the project is written.
///
/// Without symbolic links (Windows), the view is built from copies instead:
/// see `run_drc_in_copied_view`.
///
/// With `skip_creepage`, the view's `.kicad_dru` is the project's without its
/// creepage constraints, as in [`run_drc_with`]; the report says
/// `creepage_skipped` when there were constraints to leave out.
pub async fn run_drc_as_project(
    cli: &str,
    candidate: &Path,
    project_board: &Path,
    skip_creepage: bool,
) -> Result<DrcReport> {
    run_drc_as_project_with(
        cli,
        candidate,
        project_board,
        skip_creepage,
        false,
        ExcludedFindings::Omit,
        true,
    )
    .await
}

/// [`run_drc_as_project`], with the candidate's zones refilled before the
/// check when `refill_zones` is set (kicad-cli's `--refill-zones`, without
/// `--save-board`), with the excluded findings as `excluded` says, and without the schematic parity test when
/// `schematic_parity` is not: the report's `schematic_parity` is then `None`
/// with the reason, never an empty array read as a checked zero (#516).
pub async fn run_drc_as_project_with(
    cli: &str,
    candidate: &Path,
    project_board: &Path,
    skip_creepage: bool,
    refill_zones: bool,
    excluded: ExcludedFindings,
    schematic_parity: bool,
) -> Result<DrcReport> {
    let rules = if skip_creepage {
        std::fs::read_to_string(project_board.with_extension("kicad_dru"))
            .ok()
            .and_then(|dru| strip_creepage_constraints(&dru))
    } else {
        None
    };
    #[cfg(unix)]
    let mut report = {
        let (view, checked) = project_view(project_board, candidate, rules.as_deref())?;
        let report = run_drc_checking(
            cli,
            candidate,
            &checked,
            project_board,
            refill_zones,
            excluded,
            schematic_parity,
        )
        .await?;
        drop(view);
        report
    };
    #[cfg(not(unix))]
    let mut report = run_drc_in_copied_view(
        cli,
        candidate,
        project_board,
        rules.as_deref(),
        refill_zones,
        excluded,
        schematic_parity,
    )
    .await?;
    report.creepage_skipped = rules.is_some();
    Ok(report)
}

/// [`run_drc_as_project`] where symbolic links are not available (#1387):
/// kicad-cli checks a copy of `candidate` under `project_board`'s file name in
/// a temporary directory that also holds copies of the project's `.kicad_pro`,
/// its `.kicad_dru` (or `rules`, when given), and its root schematic with
/// every sheet file of its hierarchy where KiCad's loader looks for it.
///
/// A hierarchy that cannot be copied as KiCad would load it (a sheet file
/// missing or unreadable, or a relative one outside the project directory)
/// leaves the schematic out, and parity is reported as not run with the
/// reason: a root without its sheets would turn their footprints into false
/// parity findings.
/// The directory is removed when the check ends, also when it fails; nothing
/// in the project is written. Without `schematic_parity`, no schematic is
/// copied.
#[cfg(any(not(unix), test))]
async fn run_drc_in_copied_view(
    cli: &str,
    candidate: &Path,
    project_board: &Path,
    rules: Option<&str>,
    refill_zones: bool,
    excluded: ExcludedFindings,
    schematic_parity: bool,
) -> Result<DrcReport> {
    let view = tempfile::Builder::new()
        .prefix("copperpour-drc-")
        .tempdir()
        .context("create DRC project copy")?;
    let board = view
        .path()
        .join(project_board.file_name().context("board file name")?);
    std::fs::copy(candidate, &board).with_context(|| format!("copy {}", candidate.display()))?;
    copy_if_present(
        &project_board.with_extension("kicad_pro"),
        &board.with_extension("kicad_pro"),
    )?;
    match rules {
        Some(rules) => {
            std::fs::write(board.with_extension("kicad_dru"), rules).context("write DRC rules")?
        }
        None => copy_if_present(
            &project_board.with_extension("kicad_dru"),
            &board.with_extension("kicad_dru"),
        )?,
    }
    let left_out = if schematic_parity {
        copy_schematic_hierarchy(project_board, view.path())?
    } else {
        None
    };
    let mut report = run_drc_checking(
        cli,
        candidate,
        &board,
        project_board,
        refill_zones,
        excluded,
        schematic_parity,
    )
    .await?;
    if let Some(reason) = left_out {
        report.schematic_parity = None;
        report.schematic_parity_diagnostic = Some(format!(
            "kicad-cli did not run the schematic parity test for {}: the project's schematic \
             could not be copied beside the board it checked ({reason})",
            copperpour_sexp::paths::display_path(project_board)
        ));
    }
    drop(view);
    Ok(report)
}

#[cfg(any(not(unix), test))]
fn copy_if_present(from: &Path, to: &Path) -> Result<()> {
    match std::fs::copy(from, to) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("copy {}", from.display()))
        }
        _ => Ok(()),
    }
}

/// Copies the root schematic of `project_board`'s project and its sheet files
/// into `view`, each where KiCad looks for it from the copied root: a relative
/// `Sheetfile` from the directory of the copy that places it. A sheet named by
/// an absolute path, and the sheets under it, are read in place and need no
/// copy. `Some(reason)` when the hierarchy cannot be copied as KiCad would load
/// it, including when its root is absent; then nothing is copied.
pub fn copy_schematic_hierarchy(project_board: &Path, view: &Path) -> Result<Option<String>> {
    use crate::tools::saved_hierarchy::{SavedHierarchyError, load_saved_hierarchy};
    use copperpour_sexp::paths::display_path;
    use std::path::Component;

    let root = std::path::absolute(parity_root_schematic(project_board))
        .with_context(|| format!("resolve {}", project_board.display()))?;
    let hierarchy = match load_saved_hierarchy(&root) {
        Ok(hierarchy) => hierarchy,
        Err(SavedHierarchyError::Missing { path }) => {
            return Ok(Some(format!(
                "sheet file {} does not exist",
                display_path(&path)
            )));
        }
        Err(SavedHierarchyError::Invalid { path, reason }) => {
            return Ok(Some(format!("{}: {reason}", display_path(&path))));
        }
    };
    if let Some(file) = hierarchy
        .files
        .iter()
        .find(|file| file.tree.head() != Some("kicad_sch"))
    {
        return Ok(Some(format!(
            "{} is not a KiCad schematic",
            display_path(&file.path)
        )));
    }
    // (where the copy goes in the view, the file it copies)
    let mut pending = vec![(
        PathBuf::from(root.file_name().context("schematic name")?),
        root,
    )];
    let mut copies = std::collections::BTreeMap::new();
    while let Some((place, path)) = pending.pop() {
        let canonical = path
            .canonicalize()
            .with_context(|| format!("resolve {}", path.display()))?;
        let file = hierarchy
            .files
            .iter()
            .find(|file| file.canonical == canonical)
            .with_context(|| format!("{} is not in the hierarchy read", path.display()))?;
        copies.insert(place.clone(), &file.content);
        let sheetfiles = file
            .tree
            .find_all("sheet")
            .into_iter()
            .filter_map(|sheet| sheet.property_value("Sheetfile"));
        for sheetfile in sheetfiles {
            if Path::new(sheetfile).is_absolute() {
                continue;
            }
            let mut child = PathBuf::new();
            for component in place
                .parent()
                .unwrap_or(Path::new(""))
                .join(sheetfile)
                .components()
            {
                match component {
                    Component::Normal(part) => child.push(part),
                    Component::CurDir => {}
                    Component::ParentDir if child.pop() => {}
                    _ => {
                        return Ok(Some(format!(
                            "sheet file {sheetfile} placed in {} is outside the project directory",
                            display_path(&path)
                        )));
                    }
                }
            }
            pending.push((
                child,
                path.parent().unwrap_or(Path::new("")).join(sheetfile),
            ));
        }
    }
    for (place, content) in copies {
        let copy = view.join(place);
        let parent = copy.parent().unwrap_or(view);
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        std::fs::write(&copy, content).with_context(|| format!("write {}", copy.display()))?;
    }
    Ok(None)
}

/// Runs kicad-cli's DRC on `checked_pcb`, the path kicad-cli is given, and
/// reports it for `pcb`, the board whose contents that path holds: ownership
/// is read from `pcb`. `parity_board` is the board whose project schematic
/// the parity check reads, when `schematic_parity` asks for it.
async fn run_drc_checking(
    cli: &str,
    pcb: &Path,
    checked_pcb: &Path,
    parity_board: &Path,
    refill_zones: bool,
    excluded: ExcludedFindings,
    schematic_parity: bool,
) -> Result<DrcReport> {
    let report_dir = tempfile::Builder::new()
        .prefix("copperpour-drc-report-")
        .tempdir()
        .context("failed to create temporary DRC report directory")?;
    let out_path = report_dir.path().join("report.json");

    let operation = async {
        let args = drc_args(
            out_path
                .to_str()
                .context("temporary DRC path is not UTF-8")?,
            refill_zones,
            excluded,
            schematic_parity,
            checked_pcb.to_str().context("board path is not UTF-8")?,
        );
        let output = run_cli_captured(cli, &args, long_timeout()).await?;

        let json_str = read_temporary_report("DRC", &out_path, &output).await?;
        let raw: serde_json::Value = serde_json::from_str(&json_str)?;

        let mut report = parse_drc_report(&raw)?;
        if schematic_parity {
            apply_parity_evidence(&mut report, &output.stderr, parity_board);
        } else {
            report.schematic_parity = None;
            report.schematic_parity_diagnostic = Some(
                "kicad-cli was not asked to run the schematic parity test for this check"
                    .to_string(),
            );
        }

        // Ownership comes from the exact board this DRC ran on, and it is attached
        // here — the one path `run_drc` and `get_drc_violations` share — so the two
        // tools cannot report different ownership for the same violation (#413).
        //
        // A report with nothing to annotate does not pay for the board re-read and
        // parse: a clean board is the common case, and `run_drc` is called once per
        // candidate inside the routing loop.
        if report.all().any(|violation| !violation.items.is_empty()) {
            match tokio::fs::read_to_string(pcb).await {
                Ok(source) => enrich_drc_items(&mut report, &source),
                Err(error) => {
                    let reason = format!("could not re-read {}: {error}", pcb.display());
                    warn!(target: LOG_TARGET, "[BETA] DRC ownership enrichment unavailable: {reason}");
                    report.mark_ownership_unavailable(reason);
                }
            }
        }

        Ok(report)
    }
    .await;

    let cleanup = report_dir
        .close()
        .context("failed to clean up temporary DRC report directory");
    match (operation, cleanup) {
        (Ok(report), Ok(())) => Ok(report),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(cleanup_error)) => Err(cleanup_error),
        (Err(operation_error), Err(cleanup_error)) => Err(operation_error.context(format!(
            "also failed to clean up the temporary DRC report: {cleanup_error:#}"
        ))),
    }
}

/// A temporary view of `pcb`'s directory in which the sibling `.kicad_dru`
/// has no creepage constraint, and the board path inside it. `None` when there
/// is nothing to remove or the platform cannot link.
fn creepage_free_view(pcb: &Path) -> Result<Option<(tempfile::TempDir, PathBuf)>> {
    let dru_path = pcb.with_extension("kicad_dru");
    let Ok(dru) = std::fs::read_to_string(&dru_path) else {
        return Ok(None);
    };
    let Some(stripped) = strip_creepage_constraints(&dru) else {
        return Ok(None);
    };
    #[cfg(unix)]
    {
        Ok(Some(project_view(pcb, pcb, Some(&stripped))?))
    }
    #[cfg(not(unix))]
    {
        let _ = stripped;
        warn!(target: LOG_TARGET, "skip_creepage needs symbolic links; running the full DRC");
        Ok(None)
    }
}

/// A temporary view of `project_board`'s directory: a symbolic link to every
/// entry, except that the link under `project_board`'s name points to
/// `checked_board`, and, when `rules` is given, the project's `.kicad_dru` is
/// replaced by a file holding `rules`. Returns the view, removed on drop, and
/// the board path inside it. Nothing in the project directory is written.
#[cfg(unix)]
fn project_view(
    project_board: &Path,
    checked_board: &Path,
    rules: Option<&str>,
) -> Result<(tempfile::TempDir, PathBuf)> {
    let dir = project_board
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = dir
        .canonicalize()
        .with_context(|| format!("resolve {}", dir.display()))?;
    let checked_board = checked_board
        .canonicalize()
        .with_context(|| format!("resolve {}", checked_board.display()))?;
    let board_name = project_board.file_name().context("board file name")?;
    let dru_path = project_board.with_extension("kicad_dru");
    let dru_name = dru_path.file_name().context("rules file name")?;
    let view = tempfile::Builder::new()
        .prefix("copperpour-drc-")
        .tempdir()
        .context("create DRC project view")?;
    for entry in std::fs::read_dir(&dir).with_context(|| format!("list {}", dir.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if name == board_name || (rules.is_some() && name == dru_name) {
            continue;
        }
        std::os::unix::fs::symlink(entry.path(), view.path().join(&name))
            .with_context(|| format!("link {}", entry.path().display()))?;
    }
    if let Some(rules) = rules {
        std::fs::write(view.path().join(dru_name), rules).context("write DRC rules view")?;
    }
    let board = view.path().join(board_name);
    std::os::unix::fs::symlink(&checked_board, &board)
        .with_context(|| format!("link {}", checked_board.display()))?;
    Ok((view, board))
}

/// Removes every `(constraint creepage …)` from a KiCad custom rules file, and
/// any `(rule …)` left without a constraint. `None` when there is none. The
/// scan honours quoted strings and `#` comments, so parentheses inside a
/// condition or a comment do not count; everything else is kept byte for byte.
/// As in KiCad's lexer, `#` opens a comment only as a line's first non-blank
/// character; anywhere else it is text.
pub fn strip_creepage_constraints(dru: &str) -> Option<String> {
    // Spans [start, end) of every parenthesised expression, with its depth
    // and head atoms.
    struct Expr {
        start: usize,
        end: usize,
        depth: usize,
        head: String,
        second: String,
    }
    let bytes = dru.as_bytes();
    let mut stack: Vec<usize> = Vec::new();
    let mut exprs: Vec<Expr> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'#' if bytes[..i]
                .iter()
                .rev()
                .take_while(|byte| **byte != b'\n')
                .all(u8::is_ascii_whitespace) =>
            {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'(' => stack.push(i),
            b')' => {
                let start = stack.pop()?;
                let mut atoms = dru[start + 1..i]
                    .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
                    .filter(|atom| !atom.is_empty());
                let head = atoms.next().unwrap_or("").to_string();
                let second = atoms.next().unwrap_or("").to_string();
                exprs.push(Expr {
                    start,
                    end: i + 1,
                    depth: stack.len(),
                    head,
                    second,
                });
            }
            _ => {}
        }
        i += 1;
    }
    if !stack.is_empty() {
        return None;
    }
    let creepage: Vec<&Expr> = exprs
        .iter()
        .filter(|e| e.depth == 1 && e.head == "constraint" && e.second == "creepage")
        .collect();
    if creepage.is_empty() {
        return None;
    }
    let mut cut: Vec<(usize, usize)> = Vec::new();
    for rule in exprs.iter().filter(|e| e.depth == 0 && e.head == "rule") {
        let removed: Vec<&Expr> = creepage
            .iter()
            .copied()
            .filter(|e| e.start > rule.start && e.end <= rule.end)
            .collect();
        if removed.is_empty() {
            continue;
        }
        let kept = exprs
            .iter()
            .filter(|e| e.depth == 1 && e.head == "constraint" && e.second != "creepage")
            .any(|e| e.start > rule.start && e.end <= rule.end);
        if kept {
            for e in removed {
                // Take the whitespace before the constraint along with it.
                let mut start = e.start;
                while start > 0 && (bytes[start - 1] == b' ' || bytes[start - 1] == b'\t') {
                    start -= 1;
                }
                if start > 0 && bytes[start - 1] == b'\n' {
                    start -= 1;
                }
                cut.push((start, e.end));
            }
        } else {
            cut.push((rule.start, rule.end));
        }
    }
    cut.sort();
    let mut out = String::with_capacity(dru.len());
    let mut at = 0;
    for (start, end) in cut {
        if start >= at {
            out.push_str(&dru[at..start]);
            at = end;
        }
    }
    out.push_str(&dru[at..]);
    Some(out)
}

/// The `kicad-cli pcb drc` argument list. Split out so a test can pin what is
/// sent without running kicad-cli.
///
/// `--schematic-parity` is requested unless the caller leaves it out: without
/// it KiCad 10 still writes the `schematic_parity` key, as an empty array, so
/// the parser read "never asked" as "checked, none found" and a board whose
/// footprints disagreed with its schematic in 129 places reported parity `0`
/// (#516). A check that leaves it out reports parity as not run
/// ([`run_drc_checking`]).
fn drc_args<'a>(
    out_path: &'a str,
    refill_zones: bool,
    excluded: ExcludedFindings,
    schematic_parity: bool,
    pcb: &'a str,
) -> Vec<&'a str> {
    let mut args = vec!["pcb", "drc", "--output", out_path, "--format", "json"];
    if schematic_parity {
        args.push("--schematic-parity");
    }
    if refill_zones {
        args.push("--refill-zones");
    }
    match excluded {
        ExcludedFindings::Omit => {}
        // Asked alone, it selects the excluded findings and drops every other one.
        ExcludedFindings::Only => args.push("--severity-exclusions"),
        // Errors and warnings, the default, and the excluded findings.
        ExcludedFindings::Include => args.push("--severity-all"),
        ExcludedFindings::IncludeWithEachTrackError => {
            args.extend(["--severity-all", "--all-track-errors"]);
        }
    }
    args.push(pcb);
    args
}

/// KiCad's own statement that the parity test compared nothing. Written to
/// stderr, with exit 0 and an empty `schematic_parity` array, when the board's
/// project has no root schematic to read or its netlist fails to parse. KiCad
/// translates it, so only an English KiCad prints this text.
const PARITY_NOT_RUN: &str = "Failed to fetch schematic netlist for parity tests";

/// The schematic kicad-cli's parity test reads: the root of the board's own
/// project, which shares the board's file stem — the schematic eeschema opens
/// for a project, `SchematicOwnership::editor_schematic` (`<project>.kicad_pro`
/// ↔ `<project>.kicad_sch`). Measured on KiCad 10: the root beside a board is
/// read with or without its `.kicad_pro`, and a project of a different name
/// in the same directory is *not* consulted (KiCad reports
/// [`PARITY_NOT_RUN`] and writes an empty array). KiCad falls back to a
/// same-stem `.sch` if the `.kicad_sch` file is absent. Other project names
/// never qualify.
pub fn parity_root_schematic(pcb: &Path) -> std::path::PathBuf {
    let modern = pcb.with_extension("kicad_sch");
    let legacy = pcb.with_extension("sch");
    if !modern.is_file() && legacy.is_file() {
        legacy
    } else {
        modern
    }
}

/// Turn kicad-cli's "nothing to compare" back into "not checked".
///
/// With `--schematic-parity` and no root schematic for the board's project,
/// kicad-cli exits 0, prints [`PARITY_NOT_RUN`] to stderr, and writes
/// `"schematic_parity": []` — the same silent zero #245 removed,
/// now produced by KiCad. KiCad looks for that root by the same rule as
/// [`parity_root_schematic`], so its absence is the signal in every language
/// (#1355). An existing root whose netlist KiCad could not parse is known only
/// from KiCad's English statement.
///
/// A **non-empty** array is KiCad's evidence and is kept whatever stderr or
/// the filesystem say: findings cannot be un-found by a lookup failing.
fn apply_parity_evidence(report: &mut DrcReport, stderr: &str, pcb: &Path) {
    let Some(parity) = report.schematic_parity.as_ref() else {
        return;
    };
    if !parity.is_empty() {
        return;
    }
    let expected = parity_root_schematic(pcb);
    let root_state = if !expected.is_file() {
        "which does not exist"
    } else if stderr.contains(PARITY_NOT_RUN) {
        "which exists but could not be read for parity"
    } else {
        return;
    };
    report.schematic_parity = None;
    report.schematic_parity_diagnostic = Some(format!(
        "kicad-cli did not run the schematic parity test for {}: it reads the project's root \
         schematic {} ({root_state}), so the empty parity result it wrote is not a checked zero",
        pcb.display(),
        expected.display()
    ));
}

/// Name what owns every item of every violation, by exact UUID.
///
/// A `copper_edge_clearance` item reads identically whether the offending
/// `Edge.Cuts` geometry is the board outline or a cutout that a footprint
/// carries in its own artwork, and the repairs are opposite: move the part, or
/// edit the part's footprint. Footprint ownership does not make the finding
/// false — a footprint-owned cutout is still fabrication geometry, still cut
/// out of the board — it selects the remedy (#413).
///
/// Best effort by design: a board that will not parse leaves every item exactly
/// as KiCad reported it, because withholding DRC results over a failed lookup
/// would be a worse answer than an unannotated one. Split out of [`run_drc`] so
/// it is testable against a board/report pair with no `kicad-cli` present.
///
/// An item without KiCad's wording, as KiCad's API gives it, gets one from the
/// board.
pub fn enrich_drc_items(report: &mut DrcReport, board_source: &str) {
    let tree = match copperpour_sexp::parse_sexp(board_source) {
        Ok(tree) => tree,
        Err(error) => {
            let reason = format!("board did not parse: {error}");
            warn!(target: LOG_TARGET, "[BETA] DRC ownership enrichment unavailable: {reason}");
            report.mark_ownership_unavailable(reason);
            return;
        }
    };
    let index = copperpour_sexp::board::uuid_index(&tree);
    for violation in report.all_mut() {
        for item in &mut violation.items {
            item.resolve_ownership(&index);
        }
    }
}

/// Split out so it can be tested against a real `kicad-cli` report without
/// running kicad-cli.
fn parse_drc_report(raw: &serde_json::Value) -> Result<DrcReport> {
    fn category(value: &serde_json::Value) -> Option<Vec<DrcViolation>> {
        value
            .as_array()?
            .iter()
            .map(|v| {
                let severity = v["severity"].as_str().filter(|value| {
                    matches!(
                        *value,
                        "error" | "warning" | "info" | "exclusion" | "action" | "debug"
                    )
                })?;
                let rule = v["type"].as_str().filter(|value| !value.is_empty())?;
                let items: Vec<ReportItem> = match v.get("items") {
                    Some(items) => items
                        .as_array()?
                        .iter()
                        .map(|item| item.is_object().then(|| parse_report_item(item)))
                        .collect::<Option<_>>()?,
                    None => Vec::new(),
                };
                let exclusion_comment = if v["excluded"] == true {
                    Some(v["comment"].as_str()?.to_string())
                } else {
                    None
                };
                Some(DrcViolation {
                    severity: severity.to_string(),
                    description: v["description"].as_str().unwrap_or("").to_string(),
                    rule: rule.to_string(),
                    // The position lives on each involved item; a violation
                    // has no `pos` of its own.
                    pos: items.iter().find_map(|item| item.pos),
                    items,
                    exclusion_comment,
                })
            })
            .collect()
    }

    // Missing optional categories are compatible. Reject present malformed
    // categories so shared callers cannot mistake discarded findings for zero.
    let decode = |key| -> Result<_> {
        raw.get(key)
            .map(|value| {
                category(value).with_context(|| format!("DRC report has no valid '{key}' array"))
            })
            .transpose()
    };
    let ignored_checks = raw.get("ignored_checks").and_then(|checks| {
        checks
            .as_array()?
            .iter()
            .map(|check| {
                Some(IgnoredCheck {
                    key: check["key"]
                        .as_str()
                        .filter(|key| !key.is_empty())?
                        .to_string(),
                    description: check["description"].as_str().unwrap_or("").to_string(),
                })
            })
            .collect()
    });
    let ignored_checks_diagnostic = (raw.get("ignored_checks").is_some()
        && ignored_checks.is_none())
    .then(|| "KiCad's ignored_checks list could not be decoded".to_string());
    Ok(DrcReport {
        // A report without this key is not a DRC report. Defaulting it to an
        // empty list would render as a clean board, which is the failure mode
        // this whole change exists to remove.
        violations: decode("violations")?.context("DRC report has no valid 'violations' array")?,
        unconnected_items: decode("unconnected_items")?,
        schematic_parity: decode("schematic_parity")?,
        ownership_diagnostic: None,
        schematic_parity_diagnostic: None,
        creepage_skipped: false,
        ignored_checks,
        ignored_checks_diagnostic,
    })
}

// ─── Schematic Export ────────────────────────────────────────────────────────

/// What [`export_schematic_svg`] published.
#[derive(Debug)]
pub struct SchematicSvgExport {
    /// Every published path, the requested sheet's first.
    pub files: Vec<PathBuf>,
    /// Set when kicad-cli would not take the sheet on its own.
    pub from_root: Option<RootPlot>,
}

#[derive(Debug, Default, Clone)]
pub struct SchematicSvgOptions<'a> {
    pub black_and_white: bool,
    pub theme: Option<&'a str>,
}

fn schematic_svg_args<'a>(
    output_dir: &'a str,
    schematic: &'a str,
    options: &'a SchematicSvgOptions<'a>,
    pages: Option<&'a str>,
) -> Vec<&'a str> {
    let mut args = vec!["sch", "export", "svg", "--output", output_dir];
    if let Some(pages) = pages {
        args.extend(["--pages", pages]);
    }
    if options.black_and_white {
        args.push("--black-and-white");
    }
    if let Some(theme) = options.theme {
        args.push("--theme");
        args.push(theme);
    }
    args.push(schematic);
    args
}

/// KiCAD 10: `sch export svg --output <dir> [--black-and-white]
/// [--theme <name>] <input>`
///
/// kicad-cli names every file after the schematic: `<stem>.svg` for the root
/// and `<stem>-<sheetname>.svg` per child sheet. `output` names the root file
/// the caller asked for; every sheet is published under the caller's stem
/// (#25). A sheet kicad-cli refuses on its own is plotted from its project's
/// root, under the same names.
pub async fn export_schematic_svg(
    cli: &str,
    schematic: &Path,
    output: &Path,
    options: &SchematicSvgOptions<'_>,
) -> Result<SchematicSvgExport> {
    ensure_file_destination(output, "schematic SVG")?;
    let output_dir = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let caller_name = output
        .file_name()
        .context("schematic SVG output has no file name")?;
    let caller_stem = output.file_stem().unwrap_or_default().to_string_lossy();
    let staging = export_staging_dir(output)?;
    let args = schematic_svg_args(
        staging.path().to_str().unwrap(),
        schematic.to_str().unwrap(),
        options,
        None,
    );
    let from_root = match run_cli(cli, &args, long_timeout()).await {
        Ok(_) => None,
        Err(error) => {
            let plot = subsheet::root_plot_after(error, schematic)?;
            let pages = plot.subtree_pages.join(",");
            let args = schematic_svg_args(
                staging.path().to_str().unwrap(),
                plot.root.to_str().unwrap(),
                options,
                Some(&pages),
            );
            run_cli(cli, &args, long_timeout()).await?;
            Some(plot)
        }
    };

    let mut staged_files = Vec::new();
    let mut entries = tokio::fs::read_dir(staging.path()).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) == Some("svg") {
            staged_files.push(path);
        }
    }
    staged_files.sort();
    let stem = match from_root {
        None => schematic.file_stem().unwrap_or_default().to_string_lossy(),
        // `<root>-<sheet>` for the sheet, which starts the name of each below it.
        Some(_) => staged_files
            .iter()
            .filter_map(|path| Some(path.file_stem()?.to_string_lossy()))
            .min_by_key(|stem| stem.len())
            .context("kicad-cli did not create the schematic SVG")?,
    }
    .into_owned();
    let staged_root = staging.path().join(format!("{stem}.svg"));
    verify_nonempty_file(&staged_root, "schematic SVG").await?;
    // The root sorts after its children (`-` < `.`); report it first.
    if let Some(position) = staged_files.iter().position(|path| path == &staged_root) {
        let root = staged_files.remove(position);
        staged_files.insert(0, root);
    }

    let child_prefix = format!("{}-", stem);
    // A destination can equal another sheet's staged name (the caller may ask
    // for `<stem>-<sheetname>.svg`), so rename into a fresh subdirectory
    // rather than in place, where it would clobber that sheet's content.
    let rename_dir = staging.path().join("renamed");
    tokio::fs::create_dir(&rename_dir).await?;
    let mut renamed = Vec::with_capacity(staged_files.len());
    for staged in &staged_files {
        let name = staged
            .file_name()
            .context("export produced a path without a file name")?;
        let destination = if staged == &staged_root {
            caller_name.to_os_string()
        } else if let Some(rest) = name.to_string_lossy().strip_prefix(&child_prefix) {
            std::ffi::OsString::from(format!("{caller_stem}-{rest}"))
        } else {
            anyhow::bail!(
                "kicad-cli wrote an SVG name this export cannot place: {}",
                staged.display()
            );
        };
        let target = rename_dir.join(&destination);
        tokio::fs::rename(staged, &target).await?;
        renamed.push(target);
    }
    let files = publish_verified_files(&renamed, output_dir, "schematic SVG").await?;
    Ok(SchematicSvgExport { files, from_root })
}

#[derive(Debug, Clone)]
pub struct SchematicPdfOptions {
    pub black_and_white: bool,
    pub all_sheets: bool,
}

impl Default for SchematicPdfOptions {
    fn default() -> Self {
        Self {
            black_and_white: false,
            all_sheets: true,
        }
    }
}

fn schematic_pdf_args<'a>(
    output: &'a str,
    schematic: &'a str,
    options: &SchematicPdfOptions,
    pages: Option<&'a str>,
) -> Vec<&'a str> {
    let mut args = vec!["sch", "export", "pdf", "--output", output];
    if options.black_and_white {
        args.push("--black-and-white");
    }
    if let Some(pages) = pages.or((!options.all_sheets).then_some("1")) {
        args.extend(["--pages", pages]);
    }
    args.push(schematic);
    args
}

/// Context attached only to failures preparing an export's staging directory.
#[derive(Debug, thiserror::Error)]
#[error("cannot prepare the output directory for {}: {cause}", .output.display())]
pub struct OutputPreparationError {
    output: PathBuf,
    cause: String,
}

/// KiCAD 10: `sch export pdf --output <path> [--black-and-white]
/// [--pages 1] <input>`
///
/// Returns the placement plotted when kicad-cli refuses `schematic` on its own
/// and it is plotted from its project's root.
pub async fn export_schematic_pdf(
    cli: &str,
    schematic: &Path,
    output: &Path,
    options: &SchematicPdfOptions,
) -> Result<Option<RootPlot>> {
    let staged = StagedSingleFile::prepare(
        output,
        "schematic PDF",
        "schematic PDF output has no file name",
    )?;
    let args = schematic_pdf_args(
        staged.path.to_str().unwrap(),
        schematic.to_str().unwrap(),
        options,
        None,
    );
    let Err(error) = staged.run_and_publish(cli, &args).await else {
        return Ok(None);
    };
    let plot = subsheet::root_plot_after(error, schematic)?;
    let pages = if options.all_sheets {
        plot.subtree_pages.join(",")
    } else {
        plot.page.clone()
    };
    let args = schematic_pdf_args(
        staged.path.to_str().unwrap(),
        plot.root.to_str().unwrap(),
        options,
        Some(&pages),
    );
    staged.run_and_publish(cli, &args).await?;
    Ok(Some(plot))
}

/// Column and filtering options for `sch export bom`.
///
/// All-`None`/`false` reproduces kicad-cli's own defaults: the fixed
/// `Reference,Value,Footprint,QUANTITY,DNP` column set, ungrouped, DNP rows
/// included.
#[derive(Debug, Default, Clone)]
pub struct BomOptions<'a> {
    /// Ordered field list, e.g. `Reference,Value,Footprint,MPN,${QUANTITY}`.
    /// Any schematic field name works, which is how MPN/LCSC columns reach the
    /// fab; generated fields (`QUANTITY`, `DNP`, `ITEM_NUMBER`, …) may be
    /// written with or without `${}`.
    pub fields: Option<&'a str>,
    /// Ordered column headings. When omitted KiCad labels each column with its
    /// field name.
    pub labels: Option<&'a str>,
    /// Fields whose matching references collapse into one row, e.g.
    /// `Value,Footprint`.
    pub group_by: Option<&'a str>,
    /// Drop Do-Not-Populate symbols.
    pub exclude_dnp: bool,
}

/// Argument vector for the BOM export, factored out so the flags can be
/// asserted without a kicad-cli on the machine.
#[cfg(test)]
fn bom_args<'a>(output: &'a str, schematic: &'a str, options: &BomOptions<'a>) -> Vec<&'a str> {
    bom_args_with_ref_range_delimiter(output, schematic, options, None)
}

fn bom_args_with_ref_range_delimiter<'a>(
    output: &'a str,
    schematic: &'a str,
    options: &BomOptions<'a>,
    ref_range_delimiter: Option<&'a str>,
) -> Vec<&'a str> {
    let mut args = vec!["sch", "export", "bom", "--output", output];
    if let Some(fields) = options.fields {
        args.push("--fields");
        args.push(fields);
    }
    if let Some(labels) = options.labels {
        args.push("--labels");
        args.push(labels);
    }
    if let Some(group_by) = options.group_by {
        args.push("--group-by");
        args.push(group_by);
    }
    if options.exclude_dnp {
        args.push("--exclude-dnp");
    }
    if let Some(delimiter) = ref_range_delimiter {
        args.push("--ref-range-delimiter");
        args.push(delimiter);
    }
    args.push(schematic);
    args
}

/// KiCAD 10: `sch export bom --output <path> [--fields …] [--labels …]
/// [--group-by …] [--exclude-dnp] <input>`
///
/// Note: v10 BOM does NOT use `--format`. Without `--fields` kicad-cli emits
/// its fixed `Reference,Value,Footprint,QUANTITY,DNP` set, so every custom
/// schematic field (MPN, LCSC, supplier part numbers) is dropped.
pub async fn export_bom(
    cli: &str,
    schematic: &Path,
    output: &Path,
    options: &BomOptions<'_>,
) -> Result<()> {
    export_bom_with_options(cli, schematic, output, options, None).await
}

/// Export a BOM while overriding KiCad's reference-range delimiter. This is
/// intentionally crate-private so vendor policy does not expand the public
/// Rust API used by generic callers.
pub async fn export_bom_with_ref_range_delimiter(
    cli: &str,
    schematic: &Path,
    output: &Path,
    options: &BomOptions<'_>,
    delimiter: &str,
) -> Result<()> {
    export_bom_with_options(cli, schematic, output, options, Some(delimiter)).await
}

async fn export_bom_with_options(
    cli: &str,
    schematic: &Path,
    output: &Path,
    options: &BomOptions<'_>,
    ref_range_delimiter: Option<&str>,
) -> Result<()> {
    let staged = StagedSingleFile::new(output, "BOM", "BOM output has no file name")?;
    let args = bom_args_with_ref_range_delimiter(
        staged.path.to_str().unwrap_or(""),
        schematic.to_str().unwrap_or(""),
        options,
        ref_range_delimiter,
    );
    staged
        .run_and_publish(cli, &args)
        .await
        .map_err(|error| subsheet::whole_project_only(error, schematic, "a BOM"))
}

/// The `sch export netlist --format` value for a netlist format name, or
/// `None` for a name KiCad 10's kicad-cli does not list. Matched without
/// regard to case.
pub fn netlist_cli_format(format: &str) -> Option<&'static str> {
    Some(match format.to_lowercase().as_str() {
        "kicad" | "kicadsexpr" | "sexp" => "kicadsexpr",
        "xml" | "kicadxml" => "kicadxml",
        "spice" => "spice",
        "spicemodel" => "spicemodel",
        "cadstar" => "cadstar",
        "orcad" | "orcadpcb2" => "orcadpcb2",
        "pads" => "pads",
        "allegro" => "allegro",
        _ => return None,
    })
}

/// KiCAD 10: `sch export netlist --output <path> --format <fmt> <input>`
/// Valid formats: kicadsexpr, kicadxml, cadstar, orcadpcb2, spice, spicemodel, pads, allegro
pub async fn export_netlist(
    cli: &str,
    schematic: &Path,
    output: &Path,
    format: &str,
) -> Result<()> {
    // Map friendly names to v10 format values. A name kicad-cli does not
    // know is passed on unchanged for it to refuse.
    let lower = format.to_lowercase();
    let v10_format = netlist_cli_format(&lower).unwrap_or(&lower);
    let args = [
        "sch",
        "export",
        "netlist",
        "--output",
        output.to_str().unwrap(),
        "--format",
        v10_format,
        schematic.to_str().unwrap(),
    ];
    run_cli(cli, &args, long_timeout())
        .await
        .map_err(|error| subsheet::whole_project_only(error, schematic, "a netlist"))?;
    Ok(())
}

/// Report the parts a `spice` or `spicemodel` netlist just written to `output`
/// has without a model, as `unmodeled_references`. Other formats leave
/// `response` alone.
///
/// KiCad writes such a part as its reference and a model name made from it,
/// with no nets between them: `U1 __U1`.
pub fn attach_unmodeled_references(
    response: &mut serde_json::Value,
    format: &str,
    output: &Path,
) -> Result<()> {
    if !matches!(netlist_cli_format(format), Some("spice" | "spicemodel")) {
        return Ok(());
    }
    let netlist = std::fs::read(output).with_context(|| {
        format!(
            "kicad-cli reported success but the SPICE netlist {} cannot be read",
            output.display()
        )
    })?;
    // Lossy, so a value KiCad did not write in UTF-8 cannot fail the export.
    response["unmodeled_references"] = String::from_utf8_lossy(&netlist)
        .lines()
        .filter_map(|line| line.split_once(" __"))
        .filter(|(reference, model)| reference == model)
        .map(|(reference, _)| reference)
        .collect();
    Ok(())
}

// ─── PCB Export ──────────────────────────────────────────────────────────────

/// Argument vector for Gerber export. KiCad's plural `gerbers` subcommand
/// accepts the complete selection as one comma-separated `--layers` value.
fn gerber_args<'a>(
    output_dir: &'a str,
    pcb: &'a str,
    layers_csv: &'a str,
    subtract_soldermask: bool,
) -> Vec<&'a str> {
    let mut args = vec!["pcb", "export", "gerbers", "--output", output_dir];
    if !layers_csv.is_empty() {
        args.push("--layers");
        args.push(layers_csv);
    }
    if subtract_soldermask {
        args.push("--subtract-soldermask");
    }
    args.push(pcb);
    args
}

/// KiCad 10: `pcb export gerbers --output <dir> [--layers <csv>]
/// [--subtract-soldermask] <input>` (PLURAL!)
///
/// KiCad ignores the plot settings saved in the board here, its own "Subtract
/// soldermask from silkscreen" included, so `subtract_soldermask` alone decides.
pub async fn export_gerber(
    cli: &str,
    pcb: &Path,
    output_dir: &Path,
    layers: &[&str],
    subtract_soldermask: bool,
) -> Result<Vec<PathBuf>> {
    let staging = export_staging_dir(output_dir)?;
    let layers_csv = layers.join(",");
    let args = gerber_args(
        staging.path().to_str().unwrap_or(""),
        pcb.to_str().unwrap_or(""),
        &layers_csv,
        subtract_soldermask,
    );
    run_cli(cli, &args, long_timeout()).await?;

    let board_stem = pcb.file_stem().unwrap_or_default().to_string_lossy();
    let mut files = Vec::new();
    let mut entries = tokio::fs::read_dir(staging.path()).await.with_context(|| {
        format!(
            "Gerber export reported success but output directory {} is missing",
            staging.path().display()
        )
    })?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let is_gerber = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.to_ascii_lowercase().starts_with('g'));
        if name.starts_with(board_stem.as_ref()) && is_gerber {
            verify_nonempty_file(&path, "Gerber").await?;
            files.push(path);
        }
    }
    files.sort();
    let plot_count = files
        .iter()
        .filter(|path| path.extension().and_then(|value| value.to_str()) != Some("gbrjob"))
        .count();
    if plot_count < layers.len().max(1) {
        anyhow::bail!(
            "Gerber export reported success but produced {plot_count} non-empty plot file(s) for {} requested layer(s) in {}",
            layers.len(),
            staging.path().display()
        );
    }
    publish_verified_files(&files, output_dir, "Gerber").await
}

/// `--output` for a drill export names a *directory*, and some kicad-cli
/// versions decide directory-vs-file by the trailing separator alone. An empty
/// string is left alone so we never hand kicad-cli a bare separator, which
/// would mean the filesystem root. Credit to @anyn99 (#161) for catching this.
fn drill_output_dir_arg(output_dir: &str) -> String {
    let mut arg = output_dir.to_string();
    if !arg.is_empty() && !arg.ends_with(['/', '\\']) {
        arg.push(std::path::MAIN_SEPARATOR);
    }
    arg
}

/// Argument vector for the drill export, factored out so the flags can be
/// asserted without a kicad-cli on the machine.
fn drill_args<'a>(output_dir: &'a str, pcb: &'a str) -> Vec<&'a str> {
    vec![
        "pcb",
        "export",
        "drill",
        // Plated and non-plated holes as separate files. Without this flag
        // KiCad emits ONE `MixedPlating` file in which the NPTH tools are
        // distinguished only by an `#@! TA.AperFunction ... NonPlated`
        // comment — a comment most Excellon readers drop, so the fab plates
        // holes that must stay unplated (connector flanges, mounting holes).
        "--excellon-separate-th",
        "--output",
        output_dir,
        pcb,
    ]
}

/// The `.drl` files in `dir`, sorted.
async fn drill_files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("drl") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// KiCAD 10: `pcb export drill --output <dir> <input>`
///
/// `--output` is a **directory**, not a file: kicad-cli names the outputs after
/// the board (`<board>-PTH.drl` and `<board>-NPTH.drl`). Handing it a filename
/// makes KiCad create a *directory* of that name and hide the real drill files
/// one level down.
///
/// Returns the `.drl` files produced, sorted.
pub async fn export_drill(cli: &str, pcb: &Path, output_dir: &Path) -> Result<Vec<PathBuf>> {
    let staging = export_staging_dir(output_dir)?;
    let dir_arg = drill_output_dir_arg(staging.path().to_str().unwrap_or(""));
    let args = drill_args(&dir_arg, pcb.to_str().unwrap_or(""));
    run_cli(cli, &args, long_timeout()).await?;
    let files = drill_files_in(staging.path()).await;
    if files.is_empty() {
        anyhow::bail!(
            "drill export reported success but produced no .drl files in {}",
            staging.path().display()
        );
    }
    for file in &files {
        verify_nonempty_file(file, "drill").await?;
    }
    publish_verified_files(&files, output_dir, "drill").await
}

fn single_file_pcb_export_args(
    format: &str,
    output: &str,
    layers: &[&str],
    black_and_white: bool,
    pcb: &str,
) -> Result<Vec<String>> {
    // kicad-cli 10 refuses a single-file plot without layers (#465).
    anyhow::ensure!(
        !layers.is_empty(),
        "a PCB {format} plot needs at least one layer"
    );
    let mut args = vec![
        "pcb".to_string(),
        "export".to_string(),
        format.to_string(),
        "--output".to_string(),
        output.to_string(),
        "--mode-single".to_string(),
        "--layers".to_string(),
        layers.join(","),
    ];
    if black_and_white {
        args.push("--black-and-white".to_string());
    }
    args.push(pcb.to_string());
    Ok(args)
}

/// KiCAD 10: `pcb export pdf --output <path> --mode-single --layers <a,b>
/// [--black-and-white] <input>`
pub async fn export_pdf(
    cli: &str,
    pcb: &Path,
    output: &Path,
    layers: &[&str],
    black_and_white: bool,
) -> Result<()> {
    let staged = StagedSingleFile::prepare(output, "PCB PDF", "PCB PDF output has no file name")?;
    let args = single_file_pcb_export_args(
        "pdf",
        staged.path.to_str().unwrap(),
        layers,
        black_and_white,
        pcb.to_str().unwrap(),
    )?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    staged.run_and_publish(cli, &args).await
}

/// KiCAD 10: `pcb export svg --output <path> --mode-single --layers <a,b>
/// [--black-and-white] <input>`
pub async fn export_svg_pcb(
    cli: &str,
    pcb: &Path,
    output: &Path,
    layers: &[&str],
    black_and_white: bool,
) -> Result<()> {
    let staged = StagedSingleFile::prepare(output, "PCB SVG", "PCB SVG output has no file name")?;
    let args = single_file_pcb_export_args(
        "svg",
        staged.path.to_str().unwrap(),
        layers,
        black_and_white,
        pcb.to_str().unwrap(),
    )?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    staged.run_and_publish(cli, &args).await
}

/// KiCAD 10: `pcb export svg --output <dir> --mode-multi --layers <a,b>
/// --black-and-white --exclude-drawing-sheet <input>`
///
/// One file per layer, `<board>-<layer>.svg`, in `output_dir`, which KiCad
/// creates. Without `--fit-page-to-board` the board stays where it is on its
/// page, so a point of the drawing is a point of the board in millimetres.
pub async fn export_svg_layers(
    cli: &str,
    pcb: &Path,
    output_dir: &Path,
    layers: &[&str],
) -> Result<()> {
    let layers = layers.join(",");
    let args = [
        "pcb",
        "export",
        "svg",
        "--output",
        output_dir.to_str().unwrap(),
        "--mode-multi",
        "--layers",
        &layers,
        "--black-and-white",
        "--exclude-drawing-sheet",
        pcb.to_str().unwrap(),
    ];
    run_cli(cli, &args, long_timeout()).await?;
    Ok(())
}

/// KiCAD 10: `pcb export <format> --output <path> [--no-unspecified] <input>`
/// Supported 3D formats: step, vrml, glb, brep, stl, ply, stpz, u3d, xao, 3dpdf
fn export_3d_args<'a>(
    pcb: &'a str,
    output: &'a str,
    format: &str,
    include_unspecified: bool,
) -> Result<Vec<&'a str>> {
    let subcommand = match format.to_lowercase().as_str() {
        "step" | "stp" => "step",
        "vrml" | "wrl" => "vrml",
        "glb" | "gltf" => "glb",
        "brep" => "brep",
        "stl" => "stl",
        "ply" => "ply",
        "stpz" => "stpz",
        "u3d" => "u3d",
        "xao" => "xao",
        "3dpdf" | "pdf3d" => "3dpdf",
        other => anyhow::bail!(
            "Unsupported 3D format: '{}'. Supported: step, vrml, glb, brep, stl, ply, stpz, u3d, xao, 3dpdf",
            other
        ),
    };
    let mut args = vec!["pcb", "export", subcommand, "--output", output];
    if !include_unspecified {
        args.push("--no-unspecified");
    }
    args.push(pcb);
    Ok(args)
}

pub async fn export_3d(
    cli: &str,
    pcb: &Path,
    output: &Path,
    format: &str,
    include_unspecified: bool,
) -> Result<()> {
    let args = export_3d_args(
        pcb.to_str().unwrap(),
        output.to_str().unwrap(),
        format,
        include_unspecified,
    )?;
    run_cli(cli, &args, long_timeout()).await?;
    Ok(())
}

/// Argument vector for position export, factored out so the public options can
/// be regression-tested without a kicad-cli installation.
fn position_args<'a>(
    output: &'a str,
    pcb: &'a str,
    format: &'a str,
    units: &'a str,
    side: &'a str,
    exclude_dnp: bool,
) -> Vec<&'a str> {
    let mut args = vec![
        "pcb", "export", "pos", "--output", output, "--format", format, "--side", side,
    ];
    // Gerber coordinates have format-defined units; KiCad only accepts this
    // option for its ASCII and CSV position formats.
    if format != "gerber" {
        args.push("--units");
        args.push(units);
    }
    if exclude_dnp {
        args.push("--exclude-dnp");
    }
    args.push(pcb);
    args
}

/// KiCad 10: `pcb export pos --output <path> --format <fmt> --side <side>
/// [--units <units>] [--exclude-dnp] <input>`
///
/// KiCad itself omits footprints carrying `exclude_from_pos_files`; Copperpour
/// deliberately leaves that source-of-truth filtering to the exporter rather
/// than trying to post-process CSV and Gerber output differently.
pub async fn export_position_file(
    cli: &str,
    pcb: &Path,
    output: &Path,
    format: &str,
    units: &str,
    side: &str,
) -> Result<()> {
    export_position_file_with_options(cli, pcb, output, format, units, side, false).await
}

/// Export a position file while asking KiCad to omit DNP footprints. Kept
/// crate-private because this policy is currently specific to matched vendor
/// assembly packages.
pub async fn export_position_file_excluding_dnp(
    cli: &str,
    pcb: &Path,
    output: &Path,
    format: &str,
    units: &str,
    side: &str,
) -> Result<()> {
    export_position_file_with_options(cli, pcb, output, format, units, side, true).await
}

async fn export_position_file_with_options(
    cli: &str,
    pcb: &Path,
    output: &Path,
    format: &str,
    units: &str,
    side: &str,
    exclude_dnp: bool,
) -> Result<()> {
    let staged =
        StagedSingleFile::new(output, "position file", "position output has no file name")?;
    let args = position_args(
        staged.path.to_str().unwrap_or(""),
        pcb.to_str().unwrap_or(""),
        format,
        units,
        side,
        exclude_dnp,
    );
    staged.run_and_publish(cli, &args).await
}

/// KiCAD 10: `pcb export ipcd356 --output <path> <input>`
pub async fn export_ipcd356(cli: &str, pcb: &Path, output: &Path) -> Result<()> {
    let args = [
        "pcb",
        "export",
        "ipcd356",
        "--output",
        output.to_str().unwrap(),
        pcb.to_str().unwrap(),
    ];
    run_cli(cli, &args, long_timeout()).await?;
    Ok(())
}

/// KiCAD 10: `fp upgrade --output <dir> <dir>` on the text of one pre-6.0
/// `(module …)` footprint, returning the file it writes: a `(footprint …)`, which
/// KiCad 11 nests in a `(kicad_footprint_lib …)`.
///
/// The user's library is never touched: the text is copied into a private
/// temporary `.pretty` directory and the upgraded copy is read back. A
/// directory, not the file itself, is what `fp upgrade` converts — given a
/// lone `.kicad_mod` it answers "Unable to convert library" (measured on
/// KiCad 10.0.6) — and its output directory must not exist beforehand.
///
/// This is KiCad's own converter, so legacy forms such as the
/// centre/start/angle `fp_arc` are translated by the code that defines them
/// rather than by a second reading of an old grammar here.
pub async fn upgrade_legacy_footprint(cli: &str, source: &str, entry_name: &str) -> Result<String> {
    let staging = tempfile::tempdir().context("could not create a staging directory")?;
    let input = staging.path().join("legacy.pretty");
    let output = staging.path().join("upgraded.pretty");
    std::fs::create_dir(&input)?;
    // The entry name only names the staged file; KiCad reads the footprint
    // from its contents. Anything path-like is replaced so the copy cannot
    // escape the staging directory.
    let file_stem: String = entry_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let file_stem = if file_stem.is_empty() {
        "footprint".to_string()
    } else {
        file_stem
    };
    std::fs::write(input.join(format!("{file_stem}.kicad_mod")), source)?;
    let args = [
        "fp",
        "upgrade",
        "--output",
        output.to_str().context("staging path is not UTF-8")?,
        input.to_str().context("staging path is not UTF-8")?,
    ];
    run_cli(cli, &args, Duration::from_secs(60)).await?;
    let mut upgraded = std::fs::read_dir(&output)
        .with_context(|| "kicad-cli fp upgrade reported success but wrote no output directory")?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "kicad_mod"))
        .collect::<Vec<_>>();
    if upgraded.len() != 1 {
        anyhow::bail!(
            "kicad-cli fp upgrade wrote {} footprints for one input",
            upgraded.len()
        );
    }
    let text = std::fs::read_to_string(upgraded.remove(0))?;
    let root = super::parse_footprint(&text)
        .context("kicad-cli fp upgrade wrote a footprint that does not parse")?;
    if root.head() != Some("footprint") {
        anyhow::bail!("kicad-cli fp upgrade did not produce a (footprint …) root");
    }
    Ok(text)
}

/// KiCAD 10: `pcb upgrade --force <board>`, which loads the board and saves it
/// in place through KiCad's own reader and writer, whatever its version
/// (`PCBNEW_JOBS_HANDLER::JobUpgrade`).
pub async fn resave_board(cli: &str, board: &Path) -> Result<()> {
    let board = board.to_str().context("board path is not UTF-8")?;
    run_cli(cli, &["pcb", "upgrade", "--force", board], long_timeout()).await?;
    Ok(())
}

/// KiCAD 10: `pcb drc --refill-zones --save-board <board>`, which refills every
/// zone of the board and saves it in place (`PCBNEW_JOBS_HANDLER::JobExportDrc`).
/// kicad-cli saves a refill only after a DRC; its report is discarded.
pub async fn refill_and_save_board(cli: &str, board: &Path) -> Result<()> {
    let scratch = tempfile::tempdir().context("create a DRC report directory")?;
    let report = scratch.path().join("report.json");
    let args = [
        "pcb",
        "drc",
        "--refill-zones",
        "--save-board",
        "--format",
        "json",
        "--output",
        report.to_str().context("temporary DRC path is not UTF-8")?,
        board.to_str().context("board path is not UTF-8")?,
    ];
    let output = run_cli_captured(cli, &args, long_timeout()).await?;
    read_temporary_report("DRC", &report, &output).await?;
    Ok(())
}

/// KiCAD 10: `pcb export dxf --output <dir> [--layers <csv>] --mode-multi <input>`
///
/// `--layers` takes a single comma-separated value, the same as every PCB
/// exporter (the pdf/svg wrappers used to repeat the flag per layer, which
/// KiCAD 10 rejects — #250). DXF differs in output shape only: one file per
/// layer KiCad plots is written into `output_dir` (verified against KiCAD 10.0).
///
/// KiCad writes into a fresh staging directory inside `output_dir`, so files
/// already there are never mistaken for this run's output, and an existing
/// `output_dir` needs no write access to its parent. Returns the files
/// published into `output_dir`, sorted; empty when KiCad plotted nothing.
pub async fn export_dxf(
    cli: &str,
    pcb: &Path,
    output_dir: &Path,
    layers: &[&str],
) -> Result<Vec<PathBuf>> {
    let staging = staging_dir_in(output_dir)?;
    let pcb_str = pcb.to_str().unwrap();
    let layers_csv = layers.join(",");

    let mut args: Vec<&str> = vec![
        "pcb",
        "export",
        "dxf",
        "--output",
        staging.path().to_str().unwrap_or(""),
    ];
    if !layers_csv.is_empty() {
        args.push("--layers");
        args.push(&layers_csv);
    }
    args.push("--mode-multi");
    args.push(pcb_str);

    run_cli(cli, &args, long_timeout()).await?;

    let mut files = Vec::new();
    let mut entries = tokio::fs::read_dir(staging.path()).await?;
    while let Some(entry) = entries.next_entry().await? {
        files.push(entry.path());
    }
    files.sort();
    publish_verified_files(&files, output_dir, "DXF").await
}

/// KiCAD 10: `pcb export gencad --output <path> <input>`
pub async fn export_gencad(cli: &str, pcb: &Path, output: &Path) -> Result<()> {
    let args = [
        "pcb",
        "export",
        "gencad",
        "--output",
        output.to_str().unwrap(),
        pcb.to_str().unwrap(),
    ];
    run_cli(cli, &args, long_timeout()).await?;
    Ok(())
}

/// KiCAD 10: `pcb export ipc2581 --output <path> --units <mm|in> [--compress] <input>`
///
/// KiCad 10.0.8 keeps the `output` name; with `--compress` that file is a
/// zip archive holding `<output stem>.xml` (`DIALOG_EXPORT_2581::GenerateFile`).
pub async fn export_ipc2581(
    cli: &str,
    pcb: &Path,
    output: &Path,
    units: &str,
    compress: bool,
) -> Result<()> {
    let output_str = output.to_str().unwrap();
    let pcb_str = pcb.to_str().unwrap();

    let mut args: Vec<&str> = vec![
        "pcb", "export", "ipc2581", "--output", output_str, "--units", units,
    ];
    if compress {
        args.push("--compress");
    }
    args.push(pcb_str);

    run_cli(cli, &args, long_timeout()).await?;
    Ok(())
}

/// KiCAD 10: `pcb export odb --output <path> --units <mm|in> --compression <mode> <input>`
/// Compression modes (verified against KiCAD 10.0): `zip`, `none`, `tgz`.
/// KiCad 10.0.8 writes `zip` and `tgz` as one archive file at `output`, and
/// `none` as an ODB++ directory tree at `output`
/// (`DIALOG_EXPORT_ODBPP::GenerateODBPPFiles`).
pub async fn export_odb(
    cli: &str,
    pcb: &Path,
    output: &Path,
    units: &str,
    compression: &str,
) -> Result<()> {
    let args = [
        "pcb",
        "export",
        "odb",
        "--output",
        output.to_str().unwrap(),
        "--units",
        units,
        "--compression",
        compression,
        pcb.to_str().unwrap(),
    ];
    run_cli(cli, &args, long_timeout()).await?;
    Ok(())
}

// ─── Render to image ─────────────────────────────────────────────────────────

/// Render schematic to SVG (no bitmap export in KiCAD 10 CLI).
/// KiCAD 10: `sch export svg --output <dir> <input>`
///
/// Private render callers keep the schematic's own stem: the root lands at
/// `<output_dir>/<stem>.svg`, child sheets beside it.
pub async fn render_schematic_svg(
    cli: &str,
    schematic: &Path,
    output_dir: &Path,
    options: &SchematicSvgOptions<'_>,
) -> Result<(PathBuf, Option<RootPlot>)> {
    let stem = schematic.file_stem().unwrap_or_default().to_string_lossy();
    let root = output_dir.join(format!("{}.svg", stem));
    let export = export_schematic_svg(cli, schematic, &root, options).await?;
    Ok((root, export.from_root))
}

/// KiCAD 10: `pcb render --output <path> --width <w> --height <h> <input>`
///
/// `pcb render` is the 3-D renderer and takes **no** `--layers`: passing it
/// makes kicad-cli exit non-zero with `Unknown argument: --layers`, which is
/// how this was broken from 1ec5b81 (2026-07-08) through v0.2.0 and v0.2.1 —
/// every call failed, and nothing tested it. Layer-aware 2-D output is
/// [`render_pcb_svg`].
pub async fn render_pcb_png(
    cli: &str,
    pcb: &Path,
    output: &Path,
    width: u32,
    height: u32,
) -> Result<()> {
    let width_str = width.to_string();
    let height_str = height.to_string();
    let output_str = output.to_str().context("render output path is not UTF-8")?;
    let pcb_str = pcb.to_str().context("board path is not UTF-8")?;
    let args = vec![
        "pcb",
        "render",
        "--output",
        output_str,
        "--width",
        &width_str,
        "--height",
        &height_str,
        pcb_str,
    ];
    run_cli(cli, &args, long_timeout()).await?;
    Ok(())
}

/// Plot `layers` of a board to one SVG whose millimetres are the board file's.
///
/// KiCAD 10: `pcb export svg --output <path> --mode-single --layers <a,b>
/// [--black-and-white] --exclude-drawing-sheet --page-size-mode 1
/// --theme _builtin_default <input>`. Page size mode 1 is the board's own page;
/// mode 2 moves the origin to the board's box. Without `--theme` the colours are
/// those the user set in the PCB editor.
pub async fn render_pcb_svg(
    cli: &str,
    pcb: &Path,
    layers: &[&str],
    black_and_white: bool,
) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir().context("cannot create a directory for the PCB plot")?;
    let output = dir.path().join("board.svg");
    let output_str = output
        .to_str()
        .context("the path of the temporary PCB plot is not UTF-8")?;
    let pcb = pcb.to_str().context("the board path is not UTF-8")?;
    let mut args = single_file_pcb_export_args("svg", output_str, layers, black_and_white, pcb)?;
    let input = args.len() - 1;
    let board_page_in_builtin_colours = [
        "--exclude-drawing-sheet",
        "--page-size-mode",
        "1",
        "--theme",
        "_builtin_default",
    ];
    args.splice(
        input..input,
        board_page_in_builtin_colours.map(String::from),
    );
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_cli(cli, &args, long_timeout()).await?;
    verify_nonempty_file(&output, "PCB SVG").await?;
    tokio::fs::read(&output)
        .await
        .context("cannot read the temporary PCB plot")
}

#[cfg(test)]
mod schematic_export_option_tests;

#[cfg(test)]
mod three_d_export_option_tests;

#[cfg(test)]
mod pcb_plot_export_tests;

#[cfg(test)]
mod drc_parse_tests;

#[cfg(test)]
mod erc_parse_tests;

#[cfg(test)]
mod artifact_verification_tests;

#[cfg(test)]
mod gerber_export_tests;

#[cfg(test)]
mod position_export_tests;

#[cfg(test)]
mod drill_export_tests;

#[cfg(test)]
mod bom_export_tests;

#[cfg(test)]
mod drc_ownership_tests;

#[cfg(test)]
mod cli_discovery_tests;

#[cfg(test)]
mod creepage_view_tests;

/// #1387: the project view built from copies where symbolic links are not
/// available, with a KiCad-saved hierarchy: the root places `bank.kicad_sch`
/// twice, and `bank.kicad_sch` places `cell.kicad_sch` twice.
#[cfg(test)]
mod copied_view_tests;
