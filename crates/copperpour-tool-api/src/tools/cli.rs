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
/// `pcb export svg`, tracked separately.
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

#[cfg(test)]
mod schematic_export_option_tests {
    use super::*;

    #[test]
    fn svg_theme_and_monochrome_flags_reach_kicad() {
        let options = SchematicSvgOptions {
            black_and_white: true,
            theme: Some("Solarized Dark"),
        };
        let args = schematic_svg_args("/out", "/tmp/design.kicad_sch", &options, None);

        assert!(args.contains(&"--black-and-white"));
        let theme = args
            .iter()
            .position(|argument| *argument == "--theme")
            .map(|index| args[index + 1]);
        assert_eq!(theme, Some("Solarized Dark"));
        assert_eq!(args.last().copied(), Some("/tmp/design.kicad_sch"));
    }

    #[test]
    fn pdf_can_limit_the_export_to_the_root_sheet() {
        let options = SchematicPdfOptions {
            black_and_white: true,
            all_sheets: false,
        };
        let args = schematic_pdf_args("/out/design.pdf", "/tmp/design.kicad_sch", &options, None);

        assert!(args.contains(&"--black-and-white"));
        let pages = args
            .iter()
            .position(|argument| *argument == "--pages")
            .map(|index| args[index + 1]);
        assert_eq!(pages, Some("1"));
    }

    #[test]
    fn schematic_defaults_leave_kicad_theme_and_page_selection_alone() {
        let svg_options = SchematicSvgOptions::default();
        let svg = schematic_svg_args("/out", "/tmp/design.kicad_sch", &svg_options, None);
        assert!(!svg.contains(&"--black-and-white"));
        assert!(!svg.contains(&"--theme"));

        let pdf_options = SchematicPdfOptions::default();
        let pdf = schematic_pdf_args(
            "/out/design.pdf",
            "/tmp/design.kicad_sch",
            &pdf_options,
            None,
        );
        assert!(!pdf.contains(&"--black-and-white"));
        assert!(!pdf.contains(&"--pages"));
    }
}

#[cfg(test)]
mod three_d_export_option_tests {
    use super::*;

    #[test]
    fn unspecified_models_are_excluded_by_default() {
        let args =
            export_3d_args("/tmp/board.kicad_pcb", "/out/board.step", "step", false).unwrap();
        assert!(args.contains(&"--no-unspecified"));
    }

    #[test]
    fn including_unspecified_models_omits_the_exclusion_flag() {
        let args = export_3d_args("/tmp/board.kicad_pcb", "/out/board.wrl", "vrml", true).unwrap();
        assert!(!args.contains(&"--no-unspecified"));
    }
}

#[cfg(test)]
mod pcb_plot_export_tests {
    use super::*;

    #[test]
    fn layers_are_one_comma_separated_argument_for_kicad_10() {
        let args = single_file_pcb_export_args(
            "svg",
            "/out/board.svg",
            &["F.Cu", "F.Paste", "F.SilkS", "Edge.Cuts"],
            false,
            "/tmp/board.kicad_pcb",
        )
        .unwrap();

        assert_eq!(args.iter().filter(|arg| *arg == "--layers").count(), 1);
        let layers = args
            .iter()
            .position(|arg| arg == "--layers")
            .map(|index| args[index + 1].as_str());
        assert_eq!(layers, Some("F.Cu,F.Paste,F.SilkS,Edge.Cuts"));
    }

    #[test]
    fn file_output_uses_single_mode_and_refuses_empty_layers() {
        let args = single_file_pcb_export_args(
            "pdf",
            "/out/board.pdf",
            &["F.Cu"],
            false,
            "/tmp/board.kicad_pcb",
        )
        .unwrap();

        assert!(args.iter().any(|arg| arg == "--mode-single"));
        assert_eq!(
            args.last().map(String::as_str),
            Some("/tmp/board.kicad_pcb")
        );
        assert!(
            single_file_pcb_export_args(
                "pdf",
                "/out/board.pdf",
                &[],
                false,
                "/tmp/board.kicad_pcb",
            )
            .is_err()
        );
    }

    #[test]
    fn black_and_white_reaches_both_single_file_plotters() {
        for format in ["pdf", "svg"] {
            let args = single_file_pcb_export_args(
                format,
                "/out/board.plot",
                &["F.Cu"],
                true,
                "/tmp/board.kicad_pcb",
            )
            .unwrap();
            assert!(args.iter().any(|argument| argument == "--black-and-white"));
        }
    }

    #[test]
    fn cli_failures_include_stdout_and_stderr_diagnostics() {
        assert_eq!(
            cli_failure_diagnostics(b"Duplicate argument --layers\n", b""),
            "stdout:\nDuplicate argument --layers"
        );
        assert_eq!(
            cli_failure_diagnostics(b"usage text", b"fatal detail"),
            "stdout:\nusage text\nstderr:\nfatal detail"
        );
        assert_eq!(cli_failure_diagnostics(b"", b""), "no diagnostic output");
    }
}

#[cfg(test)]
mod drc_parse_tests {
    use super::*;

    /// Real `kicad-cli pcb drc --format json` output (KiCAD 10.0.0, schema
    /// https://schemas.kicad.org/drc.v1.json), captured from the bundled
    /// `ecc83-pp` demo with its track segments removed so KiCad would actually
    /// report unconnected items. Trimmed to two entries per category; nothing
    /// is reshaped.
    fn real_report() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/drc_report_kicad10.json"
        ))
        .unwrap()
    }

    /// The whole point of #245: `unconnected_items` is where an unrouted net
    /// is reported, it carries severity `error`, and only
    /// `violations` was read — so this board came back with zero errors.
    #[test]
    fn unconnected_items_are_part_of_the_result() {
        let report = parse_drc_report(&real_report()).unwrap();

        assert_eq!(report.violations.len(), 2);
        assert_eq!(report.unconnected_items.as_ref().unwrap().len(), 2);
        assert_eq!(report.schematic_parity.as_ref().unwrap().len(), 0);
        assert_eq!(report.all().count(), 4);

        // Reading `violations` alone would have said zero.
        assert_eq!(report.error_count(), 2);
        assert!(
            report
                .unconnected_items
                .as_ref()
                .unwrap()
                .iter()
                .all(|v| v.severity == "error")
        );
    }

    /// KiCad lists the checks a run had switched off under `ignored_checks`,
    /// each with its key and description. They are read as KiCad wrote them,
    /// in its order.
    #[test]
    fn the_checks_kicad_ignored_are_read_from_the_report() {
        let report = parse_drc_report(&real_report()).unwrap();

        let ignored = report.ignored_checks.expect("KiCad 10 writes the list");
        assert_eq!(
            ignored
                .iter()
                .map(|check| check.key.as_str())
                .collect::<Vec<_>>(),
            [
                "missing_courtyard",
                "tuning_profile_track_geometries",
                "footprint_filters_mismatch",
                "footprint_type_mismatch"
            ]
        );
        assert_eq!(ignored[0].description, "Footprint has no courtyard defined");
    }

    /// The scoping control for #541: `pcb drc` has its own report writer and
    /// never carried the ÷100 defect, so its coordinates must reach the caller
    /// exactly as KiCad wrote them. This fixture is a real KiCad 10.0.0
    /// report, a version the ERC correction *does* apply to, so a correction
    /// that leaked out of the ERC reader would move these numbers.
    #[test]
    fn drc_coordinates_are_never_rescaled() {
        let raw = real_report();
        let report = parse_drc_report(&raw).unwrap();

        let expected = |index: usize| {
            let pos = &raw["violations"][index]["items"][0]["pos"];
            (pos["x"].as_f64().unwrap(), pos["y"].as_f64().unwrap())
        };
        // Restated from the fixture, which is KiCad's own output: the board's
        // first violation sits at these millimetres.
        assert_eq!(expected(0), (121.285, 136.525));

        for (index, violation) in report.violations.iter().enumerate() {
            let pos = violation.pos.as_ref().expect("items[0].pos");
            assert_eq!((pos.x, pos.y), expected(index));
        }
        for violation in report.all() {
            for item in &violation.items {
                let pos = item.pos.as_ref().expect("every item here has one");
                assert!(
                    pos.x > 1.0 && pos.y > 1.0,
                    "a scaled coordinate would be two orders of magnitude smaller: {pos:?}"
                );
                assert!(
                    item.kicad_reported_pos.is_none(),
                    "withholding is an ERC-only state"
                );
            }
        }
    }

    /// KiCad reports a position per *involved item*, not one per violation.
    /// Reading a top-level `pos` — which the schema has never had — made every
    /// position `null`, and the rule key was dropped entirely, leaving the
    /// caller with prose they cannot act on.
    #[test]
    fn a_violation_carries_its_rule_key_and_a_real_position() {
        let report = parse_drc_report(&real_report()).unwrap();
        let first = &report.violations[0];

        assert!(
            !first.rule.is_empty(),
            "the rule key is what you fix or waive"
        );
        let pos = first
            .pos
            .as_ref()
            .expect("position comes from items[0].pos");
        assert!(pos.x != 0.0 || pos.y != 0.0);

        let unconnected = &report.unconnected_items.as_ref().unwrap()[0];
        assert_eq!(unconnected.rule, "unconnected_items");
        assert!(unconnected.pos.is_some());
    }

    /// `unconnected_items` says "Missing connection between items" and nothing
    /// else; the pads and the net live in the items, so dropping them left the
    /// caller with "something, somewhere, is unrouted".
    #[test]
    fn a_violation_keeps_every_item_it_names() {
        let report = parse_drc_report(&real_report()).unwrap();
        let unconnected = &report.unconnected_items.as_ref().unwrap()[0];

        assert_eq!(unconnected.description, "Missing connection between items");
        assert_eq!(unconnected.items.len(), 2);
        assert_eq!(
            unconnected.items[0].description,
            "PTH pad 1 [Net-(P3-P1)] of C1"
        );
        assert_eq!(
            unconnected.items[1].description,
            "PTH pad 1 [Net-(P3-P1)] of P3"
        );
        assert!(unconnected.items.iter().all(|item| item.uuid.is_some()));
        assert!(unconnected.items.iter().all(|item| item.pos.is_some()));

        // The violation's own position stays the first item's.
        let pos = unconnected.pos.as_ref().unwrap();
        let first = unconnected.items[0].pos.as_ref().unwrap();
        assert_eq!((pos.x, pos.y), (first.x, first.y));
    }

    /// The two `silk_edge_clearance` violations share a severity, a rule, a
    /// description and a first-item position. Without the items they serialise
    /// identically, and a caller cannot tell there are two problems.
    #[test]
    fn two_violations_alike_but_for_their_items_stay_distinguishable() {
        let report = parse_drc_report(&real_report()).unwrap();
        let (first, second) = (&report.violations[0], &report.violations[1]);

        assert_eq!(first.rule, second.rule);
        assert_eq!(first.description, second.description);
        assert_eq!(
            serde_json::to_value(&first.items[0]).unwrap(),
            serde_json::to_value(&second.items[0]).unwrap()
        );
        assert_ne!(
            serde_json::to_value(first).unwrap(),
            serde_json::to_value(second).unwrap(),
            "two different problems must not serialise byte-identically"
        );
    }

    /// A report missing `violations` is not a DRC report. Defaulting it to an
    /// empty list renders as a clean board, which is the failure this change
    /// exists to remove.
    #[test]
    fn a_report_without_violations_is_an_error_not_a_clean_board() {
        let error = parse_drc_report(&serde_json::json!({ "source": "x.kicad_pcb" }))
            .expect_err("a report with no violations array is not a result");
        assert!(format!("{error:#}").contains("violations"));
    }

    /// A kicad-cli that does not report a category must read as `None`, never
    /// as zero: "none found" and "never asked" are different answers, and only
    /// one of them justifies calling a board clean.
    #[test]
    fn an_unreported_category_is_absent_not_zero() {
        let report = parse_drc_report(&serde_json::json!({ "violations": [] })).unwrap();
        assert!(report.unconnected_items.is_none());
        assert!(report.schematic_parity.is_none());
        assert_eq!(
            report.missing_categories(),
            vec!["unconnected_items", "schematic_parity"]
        );
    }

    /// #516: the parity test is opt-in on the kicad-cli side. Without the flag
    /// KiCad writes the key as an empty array, which #245's parser correctly
    /// read as a checked zero — so the flag must be on every invocation, and
    /// this pins it at the argv level, where it disappeared.
    #[test]
    fn drc_always_asks_kicad_for_schematic_parity() {
        for (refill, excluded, severity) in [
            (false, ExcludedFindings::Omit, None),
            (true, ExcludedFindings::Omit, None),
            (false, ExcludedFindings::Only, Some("--severity-exclusions")),
            (true, ExcludedFindings::Include, Some("--severity-all")),
            (
                true,
                ExcludedFindings::IncludeWithEachTrackError,
                Some("--severity-all"),
            ),
        ] {
            let args = drc_args(
                "/out/board.drc.json",
                refill,
                excluded,
                true,
                "/in/board.kicad_pcb",
            );
            let flag = args
                .iter()
                .position(|argument| *argument == "--schematic-parity")
                .expect("--schematic-parity is sent");
            // Flags before the positional input file, as kicad-cli expects.
            assert_eq!(args.last(), Some(&"/in/board.kicad_pcb"));
            assert!(flag < args.len() - 1);
            assert_eq!(args.contains(&"--refill-zones"), refill);
            let asked = args.iter().find(|arg| arg.starts_with("--severity"));
            assert_eq!(asked.copied(), severity);
            assert_eq!(
                args.contains(&"--all-track-errors"),
                excluded == ExcludedFindings::IncludeWithEachTrackError
            );
            assert_eq!(&args[..2], ["pcb", "drc"]);
        }
        let args = drc_args(
            "/out/board.drc.json",
            true,
            ExcludedFindings::Omit,
            false,
            "/in/board.kicad_pcb",
        );
        assert!(!args.contains(&"--schematic-parity"), "{args:?}");
        assert_eq!(args.last(), Some(&"/in/board.kicad_pcb"));
    }

    const NOT_RUN_STDERR: &str = "Failed to fetch schematic netlist for parity tests.\n\
                                   Schematic parity tests require a fully annotated schematic.\n";

    /// KiCad 10.0.8's German catalog (`translation/pofiles/de.po`) for the two
    /// lines of [`NOT_RUN_STDERR`]: what a German KiCad prints instead.
    const NOT_RUN_STDERR_DE: &str = "Konnte Schaltplannetzliste für Paritätstests nicht abrufen.\n\
         Schaltplan-Paritätstest benötigt einen vollständig annotierten Schaltplan.\n";

    /// Measured on KiCad 10: no root schematic for the board's project → exit
    /// 0, KiCad's statement on stderr, `"schematic_parity": []`. It must come
    /// back as "not checked", with the root it would have read, in whatever
    /// language KiCad wrote the statement (#1355).
    #[test]
    fn an_empty_parity_array_without_the_root_schematic_is_unchecked_in_any_language() {
        let tmp = tempfile::tempdir().unwrap();
        let pcb = tmp.path().join("lone.kicad_pcb");
        for stderr in [NOT_RUN_STDERR_DE, NOT_RUN_STDERR] {
            let mut report = parse_drc_report(&real_report()).unwrap();
            assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));

            apply_parity_evidence(&mut report, stderr, &pcb);

            assert!(report.schematic_parity.is_none(), "{stderr}");
            assert!(report.missing_categories().contains(&"schematic_parity"));
            let reason = report.schematic_parity_diagnostic.as_deref().unwrap();
            assert!(
                reason.contains("did not run the schematic parity test"),
                "{reason}"
            );
            assert!(reason.contains("lone.kicad_sch"), "{reason}");
            assert!(reason.contains("does not exist"), "{reason}");
            // The other categories are untouched.
            assert_eq!(report.violations.len(), 2);
            assert_eq!(report.unconnected_items.as_ref().map(Vec::len), Some(2));
        }
    }

    /// A non-empty array is KiCad's evidence and survives whatever the lookup
    /// says — even a stderr that claims the test did not run.
    #[test]
    fn a_non_empty_parity_array_is_kept_whatever_the_lookup_says() {
        let mut raw = real_report();
        raw["schematic_parity"] = raw["violations"].clone();
        let mut report = parse_drc_report(&raw).unwrap();
        assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(2));

        apply_parity_evidence(
            &mut report,
            NOT_RUN_STDERR,
            Path::new("/nowhere/lone.kicad_pcb"),
        );

        assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(2));
        assert!(report.schematic_parity_diagnostic.is_none());
        assert!(!report.missing_categories().contains(&"schematic_parity"));
    }

    /// With the root schematic present, an empty array is a real checked zero
    /// unless KiCad states the parity test did not run (its netlist did not
    /// parse).
    #[test]
    fn with_the_root_present_only_kicads_statement_makes_an_empty_array_unchecked() {
        let tmp = tempfile::tempdir().unwrap();
        let pcb = tmp.path().join("board.kicad_pcb");
        std::fs::copy(
            crate::test_support::core_fixture("schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
            pcb.with_extension("kicad_sch"),
        )
        .unwrap();

        let mut report = parse_drc_report(&real_report()).unwrap();
        apply_parity_evidence(&mut report, "", &pcb);
        assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));
        assert!(report.schematic_parity_diagnostic.is_none());

        let mut report = parse_drc_report(&real_report()).unwrap();
        apply_parity_evidence(&mut report, NOT_RUN_STDERR, &pcb);
        assert!(report.schematic_parity.is_none());
        let reason = report.schematic_parity_diagnostic.as_deref().unwrap();
        assert!(reason.contains("exists but could not be read"), "{reason}");
    }

    /// A kicad-cli that never reported the category stays "not reported" and
    /// gains no diagnostic claiming a schematic was missing.
    #[test]
    fn a_missing_parity_category_is_left_alone() {
        let mut report = parse_drc_report(&serde_json::json!({ "violations": [] })).unwrap();

        apply_parity_evidence(&mut report, NOT_RUN_STDERR, Path::new("/x/board.kicad_pcb"));

        assert!(report.schematic_parity.is_none());
        assert!(report.schematic_parity_diagnostic.is_none());
    }

    /// The root the parity test reads is the board's own project's, through
    /// the project↔root stem relation; a project of another name beside the
    /// board is not it (measured: KiCad does not consult it).
    #[test]
    fn the_parity_root_is_the_boards_own_project_root() {
        let tmp = tempfile::tempdir().unwrap();
        let board = tmp.path().join("ecc83-pp.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb)").unwrap();
        std::fs::write(tmp.path().join("ecc83-pp.kicad_pro"), "{}").unwrap();
        std::fs::write(tmp.path().join("ecc83-pp.kicad_sch"), "(kicad_sch)").unwrap();
        std::fs::write(tmp.path().join("other.kicad_pro"), "{}").unwrap();
        std::fs::write(tmp.path().join("other.kicad_sch"), "(kicad_sch)").unwrap();

        let root = parity_root_schematic(&board);
        assert_eq!(root, tmp.path().join("ecc83-pp.kicad_sch"));
        assert!(root.is_file());

        let legacy = board.with_extension("sch");
        std::fs::File::create(&legacy).unwrap();
        assert_eq!(parity_root_schematic(&board), root);
        std::fs::remove_file(root).unwrap();
        assert_eq!(parity_root_schematic(&board), legacy);

        let renamed = tmp.path().join("renamed.kicad_pcb");
        let root = parity_root_schematic(&renamed);
        assert_eq!(root, tmp.path().join("renamed.kicad_sch"));
        assert!(
            !root.is_file(),
            "another project's root is not this board's"
        );
    }

    /// Live, against KiCad's own ecc83 demo: with its schematic beside the
    /// board the parity test reports real `footprint_symbol_mismatch` items
    /// (six on KiCad 10.0), and the same board copied alone reports the
    /// category as unchecked, not zero.
    ///
    ///     KICAD_CLI=C:/KiCad/10.0/bin/kicad-cli.exe \
    ///     KICAD_DEMOS=C:/KiCad/10.0/share/kicad/demos \
    ///     cargo test -p copperpour-tool-api --lib drc_parse_tests::live -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "needs a real kicad-cli and the bundled KiCad demos"]
    async fn live_parity_is_checked_when_the_schematic_is_beside_the_board() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let demos = std::env::var("KICAD_DEMOS")
            .unwrap_or_else(|_| "C:/KiCad/10.0/share/kicad/demos".to_string());
        let demo = Path::new(&demos).join("ecc83");
        let tmp = tempfile::tempdir().unwrap();

        let with_sch = tmp.path().join("with_sch");
        std::fs::create_dir(&with_sch).unwrap();
        for name in [
            "ecc83-pp.kicad_pcb",
            "ecc83-pp.kicad_sch",
            "ecc83-pp.kicad_pro",
            "ecc83-pp.kicad_sym",
            "fp-lib-table",
        ] {
            std::fs::copy(demo.join(name), with_sch.join(name)).unwrap();
        }
        let report = run_drc(&cli, &with_sch.join("ecc83-pp.kicad_pcb"), false)
            .await
            .expect("kicad-cli pcb drc on the demo with its schematic");
        let parity = report.schematic_parity.as_ref().expect("parity checked");
        assert!(!parity.is_empty(), "KiCad's own demo has parity findings");
        assert!(parity.iter().any(|v| v.rule == "footprint_symbol_mismatch"));
        assert!(report.schematic_parity_diagnostic.is_none());

        let lone = tmp.path().join("lone");
        std::fs::create_dir(&lone).unwrap();
        std::fs::copy(
            demo.join("ecc83-pp.kicad_pcb"),
            lone.join("ecc83-pp.kicad_pcb"),
        )
        .unwrap();
        let report = run_drc(&cli, &lone.join("ecc83-pp.kicad_pcb"), false)
            .await
            .expect("kicad-cli pcb drc on the lone board");
        assert!(report.schematic_parity.is_none());
        assert!(report.missing_categories().contains(&"schematic_parity"));
        assert!(
            report
                .schematic_parity_diagnostic
                .as_deref()
                .is_some_and(|reason| reason.contains("does not exist"))
        );

        // A project of another name beside the board is not consulted.
        let renamed = tmp.path().join("renamed");
        std::fs::create_dir(&renamed).unwrap();
        for name in [
            "ecc83-pp.kicad_pro",
            "ecc83-pp.kicad_sch",
            "ecc83-pp.kicad_sym",
            "fp-lib-table",
        ] {
            std::fs::copy(demo.join(name), renamed.join(name)).unwrap();
        }
        std::fs::copy(
            demo.join("ecc83-pp.kicad_pcb"),
            renamed.join("other.kicad_pcb"),
        )
        .unwrap();
        let report = run_drc(&cli, &renamed.join("other.kicad_pcb"), false)
            .await
            .expect("kicad-cli pcb drc on the renamed board");
        assert!(report.schematic_parity.is_none());
        assert!(
            report
                .schematic_parity_diagnostic
                .as_deref()
                .is_some_and(|reason| reason.contains("other.kicad_sch"))
        );
    }
}

#[cfg(test)]
mod erc_parse_tests {
    use super::*;

    fn erc_cli(
        dir: &Path,
        stem: &str,
        observed_path: &Path,
        report: Option<&str>,
        exit_code: i32,
    ) -> PathBuf {
        let observed = observed_path.display();
        let unix_report = report
            .map(|contents| format!("printf '%s' '{contents}' > \"$4\"\n"))
            .unwrap_or_default();
        let windows_report = report
            .map(|contents| format!("> \"%~4\" echo {contents}\r\n"))
            .unwrap_or_default();
        test_support::write_script(
            dir,
            stem,
            &format!(
                "#!/bin/sh\nprintf '%s' \"$4\" > \"{observed}\"\n{unix_report}exit {exit_code}\n"
            ),
            &format!(
                "@echo off\r\n> \"{observed}\" echo %~4\r\n{windows_report}exit /b {exit_code}\r\n"
            ),
        )
    }

    /// A report kicad-cli could write for a schematic with nothing wrong.
    /// No character in it is special to `cmd.exe`'s `echo`.
    const CLEAN_REPORT: &str = r#"{"sheets":[{"path":"/","violations":[]}]}"#;

    fn assert_empty(directory: &Path) {
        assert_eq!(
            std::fs::read_dir(directory).unwrap().count(),
            0,
            "temporary ERC directory should contain no artifacts"
        );
    }

    /// Shape produced by `kicad-cli sch erc --format json` (KiCAD 10.0.3,
    /// schema https://schemas.kicad.org/erc.v1.json), trimmed to the fields
    /// the parser touches. Captured from a real run on a 2-resistor divider.
    fn real_report() -> serde_json::Value {
        serde_json::json!({
            "$schema": "https://schemas.kicad.org/erc.v1.json",
            "coordinate_units": "mm",
            "kicad_version": "10.0.3",
            "sheets": [
                {
                    "path": "/",
                    "uuid_path": "/14ad3364-2bf7-4e0f-ab6e-27bd0021e859",
                    "violations": [
                        {
                            "description": "Pin not connected",
                            "items": [
                                {
                                    "description": "Symbol R1 Pin 1 [Passive, Line]",
                                    "pos": { "x": 1.0033, "y": 0.762 },
                                    "uuid": "bf26e4e8-972e-4f6c-8144-fe6b3fdd68ad"
                                }
                            ],
                            "severity": "error",
                            "type": "pin_not_connected"
                        },
                        {
                            "description": "Pin not connected",
                            "items": [
                                {
                                    "description": "Symbol R2 Pin 2 [Passive, Line]",
                                    "pos": { "x": 1.0033, "y": 1.143 },
                                    "uuid": "da98d3c5-aa74-4df3-8151-0d6e1e166975"
                                }
                            ],
                            "severity": "warning",
                            "type": "pin_not_connected"
                        },
                        {
                            "description": "Pins of type Power output and Power output are connected",
                            "items": [
                                {
                                    "description": "Symbol #PWR031 Pin 1 [Power output, Line]",
                                    "pos": { "x": 1.4351, "y": 0.889 },
                                    "uuid": "0f7ec4d9-8a03-4a2f-8f9c-3d8f3f4e1c22"
                                },
                                {
                                    "description": "Symbol U2 Pin 5 [VOUT, Power output, Line]",
                                    "pos": { "x": 1.6002, "y": 1.016 },
                                    "uuid": "5b6a1f42-2c17-4f0b-9a6e-8c3f7d21e0a4"
                                }
                            ],
                            "severity": "error",
                            "type": "pin_to_pin"
                        }
                    ]
                }
            ]
        })
    }

    #[tokio::test]
    async fn erc_report_never_touches_the_project_directory() {
        let project = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let control = tempfile::tempdir().unwrap();
        let schematic = project.path().join("clock.kicad_sch");
        let legacy_report = schematic.with_extension("erc.json");
        std::fs::write(&schematic, "(kicad_sch)").unwrap();
        std::fs::write(&legacy_report, b"user-owned report").unwrap();

        let observed = control.path().join("observed.txt");
        let cli = erc_cli(
            control.path(),
            "erc-success",
            &observed,
            Some(CLEAN_REPORT),
            0,
        );

        #[cfg(unix)]
        let original_permissions = {
            use std::os::unix::fs::PermissionsExt;
            let original = std::fs::metadata(project.path()).unwrap().permissions();
            let mut read_only = original.clone();
            read_only.set_mode(0o555);
            std::fs::set_permissions(project.path(), read_only).unwrap();
            original
        };

        let result =
            run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path())).await;

        #[cfg(unix)]
        std::fs::set_permissions(project.path(), original_permissions).unwrap();

        assert!(result.unwrap().violations.is_empty());
        assert_eq!(std::fs::read(&legacy_report).unwrap(), b"user-owned report");
        let report_path = PathBuf::from(std::fs::read_to_string(observed).unwrap().trim());
        assert!(report_path.starts_with(scratch.path()));
        assert_ne!(report_path.parent(), Some(project.path()));
        assert!(!report_path.exists(), "temporary report should be removed");
        assert_empty(scratch.path());
    }

    #[tokio::test]
    async fn concurrent_erc_runs_use_distinct_report_paths() {
        let project = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let control = tempfile::tempdir().unwrap();
        let schematic = project.path().join("clock.kicad_sch");
        std::fs::write(&schematic, "(kicad_sch)").unwrap();

        let observed_a = control.path().join("observed-a.txt");
        let observed_b = control.path().join("observed-b.txt");
        let cli_a = erc_cli(control.path(), "erc-a", &observed_a, Some(CLEAN_REPORT), 0);
        let cli_b = erc_cli(control.path(), "erc-b", &observed_b, Some(CLEAN_REPORT), 0);

        let (result_a, result_b) = tokio::join!(
            run_erc_with_temp_root(cli_a.to_str().unwrap(), &schematic, Some(scratch.path())),
            run_erc_with_temp_root(cli_b.to_str().unwrap(), &schematic, Some(scratch.path()))
        );
        result_a.unwrap();
        result_b.unwrap();

        let path_a = PathBuf::from(std::fs::read_to_string(observed_a).unwrap().trim());
        let path_b = PathBuf::from(std::fs::read_to_string(observed_b).unwrap().trim());
        assert_ne!(path_a, path_b);
        assert!(path_a.starts_with(scratch.path()));
        assert!(path_b.starts_with(scratch.path()));
        assert_empty(scratch.path());
    }

    #[tokio::test]
    async fn temporary_report_is_cleaned_after_cli_and_parse_failures() {
        let project = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let control = tempfile::tempdir().unwrap();
        let schematic = project.path().join("clock.kicad_sch");
        std::fs::write(&schematic, "(kicad_sch)").unwrap();

        let failed_cli = erc_cli(
            control.path(),
            "erc-fails",
            &control.path().join("failed-path.txt"),
            None,
            7,
        );
        run_erc_with_temp_root(
            failed_cli.to_str().unwrap(),
            &schematic,
            Some(scratch.path()),
        )
        .await
        .expect_err("CLI failure must be returned");
        assert_empty(scratch.path());

        let malformed_cli = erc_cli(
            control.path(),
            "erc-malformed",
            &control.path().join("malformed-path.txt"),
            Some("not-json"),
            0,
        );
        run_erc_with_temp_root(
            malformed_cli.to_str().unwrap(),
            &schematic,
            Some(scratch.path()),
        )
        .await
        .expect_err("malformed report must be returned");
        assert_empty(scratch.path());
    }

    #[test]
    fn parses_violations_nested_under_sheets() {
        let violations = parse_erc_json(&real_report()).unwrap().violations;
        assert_eq!(
            violations.len(),
            3,
            "must flatten sheets[].violations — a top-level 'violations' key does not exist in ERC reports"
        );
        assert_eq!(violations[0].severity, "error");
        assert!(violations[0].description.contains("Pin not connected"));
        assert!(
            violations[0].description.contains("R1"),
            "description should name the offending item"
        );
        assert_eq!(violations[0].sheet.as_deref(), Some("/"));
        let pos = violations[0].items[0].pos.as_ref().expect("item position");
        // 1.0033 in the report; the fixture was written by KiCad 10.0.3, which
        // is inside the scaled range, so the sheet position is 100.33 mm.
        assert!((pos.x - 100.33).abs() < 1e-9);
        assert_eq!(violations[1].severity, "warning");
    }

    /// A `pin_to_pin` violation names both conflicting pins, and the second is
    /// regularly the one that explains the first — here the regulator output
    /// that makes the `PWR_FLAG` redundant. Keeping only `items[0]` sent the
    /// caller back to `kicad-cli` by hand.
    #[test]
    fn every_item_of_a_violation_survives() {
        let conflict = &parse_erc_json(&real_report()).unwrap().violations[2];
        assert_eq!(conflict.items.len(), 2);
        assert!(conflict.items[0].description.contains("#PWR031"));
        let explains = &conflict.items[1];
        assert!(explains.description.contains("U2 Pin 5"));
        assert!((explains.pos.as_ref().expect("item position").y - 101.6).abs() < 1e-9);
        assert_eq!(
            explains.uuid.as_deref(),
            Some("5b6a1f42-2c17-4f0b-9a6e-8c3f7d21e0a4")
        );
    }

    /// `type` is the addressable key; `description` beside it is prose.
    #[test]
    fn violations_carry_kicads_rule_key() {
        let violations = parse_erc_json(&real_report()).unwrap().violations;
        assert_eq!(violations[0].rule, "pin_not_connected");
        assert_eq!(violations[2].rule, "pin_to_pin");
    }

    /// The violation description predates `items` and callers read it, so a
    /// second item must not change what it says.
    #[test]
    fn the_description_still_names_the_first_item_only() {
        let conflict = &parse_erc_json(&real_report()).unwrap().violations[2];
        assert!(conflict.description.contains("#PWR031"));
        assert!(!conflict.description.contains("U2"));
    }

    /// KiCad omits `pos` and `uuid` on some item kinds; that must not drop the
    /// item, whose description is still the only thing naming the offender.
    #[test]
    fn an_item_without_a_position_is_still_reported() {
        let violations = parse_erc_json(&serde_json::json!({
            "kicad_version": "10.0.6",
            "sheets": [{
                "path": "/",
                "violations": [{
                    "description": "Label not connected",
                    "items": [{ "description": "Label VIN" }],
                    "severity": "warning",
                    "type": "label_dangling"
                }]
            }]
        }))
        .unwrap()
        .violations;
        assert_eq!(violations[0].items.len(), 1);
        assert!(violations[0].items[0].pos.is_none());
        assert!(violations[0].items[0].uuid.is_none());
        assert!(violations[0].description.contains("Label VIN"));
    }

    /// KiCad 10.0.6's own ERC JSON for the committed `single_pin_nets`
    /// hierarchy, and — the oracle — its own *text* report of the same run,
    /// whose coordinates were never affected. Provenance and the item table
    /// are in `erc_coordinate_scale.README.md`.
    const AFFECTED_REPORT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_6.json"
    );
    const AFFECTED_TEXT_REPORT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_6.rpt"
    );
    /// A KiCad carrying the upstream fix writing the same hierarchy: its JSON
    /// report, and that same run's text report. Captured from a build of the
    /// 10.0 branch, which is where the fix lives until 10.0.7 ships — see the
    /// README for the build and for why its version had to be stamped.
    const FIXED_REPORT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_7.json"
    );
    const FIXED_TEXT_REPORT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_7.rpt"
    );
    /// The same branch build with upstream's version left as it is: it
    /// carries the fix but stamps its report `10.0.6`.
    const UNRELEASED_BRANCH_REPORT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_branch.json"
    );

    /// The release upstream fixed kicad#25582 in. Restated here as the promise
    /// the tests hold Copperpour to, deliberately not read from the constant the
    /// implementation gates on.
    const FIRST_FIXED_KICAD: &str = "10.0.7";

    /// Every `@(x mm, y mm): description` line of a KiCad ERC text report, in
    /// file order — which is the order the JSON report lists the same items
    /// in. Deliberately parsed here rather than transcribed, so the
    /// expectations stay KiCad's numbers.
    fn text_report_items(report: &str) -> Vec<(f64, f64, String)> {
        report
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("@(")?;
                let (x, rest) = rest.split_once(" mm, ")?;
                let (y, description) = rest.split_once(" mm): ")?;
                Some((
                    x.parse().ok()?,
                    y.parse().ok()?,
                    description.trim().to_string(),
                ))
            })
            .collect()
    }

    fn reported_items(violations: &[ErcViolation]) -> Vec<&ReportItem> {
        violations.iter().flat_map(|v| v.items.iter()).collect()
    }

    /// The whole point of the correction: what `run_erc` reports has to be
    /// findable on the sheet, which is what KiCad's own text report says it is.
    #[test]
    fn an_affected_reports_coordinates_are_put_back_where_kicad_says_they_are() {
        let report = parse_erc_json(&serde_json::from_str(AFFECTED_REPORT).unwrap()).unwrap();
        let oracle = text_report_items(AFFECTED_TEXT_REPORT);
        assert_eq!(oracle.len(), 12, "the text report names 12 items");

        assert_eq!(report.coordinates.status, ErcCoordinateStatus::Corrected);
        assert_eq!(report.coordinates.kicad_version.as_deref(), Some("10.0.6"));
        assert_eq!(report.coordinates.scale_applied, Some(100.0));
        assert!(report.coordinates.reason.contains(FIRST_FIXED_KICAD));

        let items = reported_items(&report.violations);
        assert_eq!(items.len(), oracle.len());
        for (item, (x, y, description)) in items.iter().zip(&oracle) {
            let pos = item
                .pos
                .as_ref()
                .expect("every item in this report has one");
            assert!(
                (pos.x - x).abs() < 1e-9 && (pos.y - y).abs() < 1e-9,
                "{} reported at ({}, {}), text report says ({x}, {y})",
                item.description,
                pos.x,
                pos.y
            );
            assert!(item.kicad_reported_pos.is_none(), "nothing was withheld");
            // KiCad scales the measurement inside its own violation text the
            // same way, and Copperpour does not rewrite KiCad's prose — so the
            // three wire items keep the description KiCad wrote.
            if !description.contains("length") {
                assert_eq!(&item.description, description);
            }
        }
        assert_eq!(
            reported_items(&report.violations)
                .iter()
                .filter(|item| item.description.contains("length 0.1270 mm"))
                .count(),
            3,
            "the scaled-down lengths in KiCad's prose are left alone"
        );
    }

    /// The fixture is only evidence while it still shows the defect: if a
    /// later capture is dropped in unscaled, the test above would pass by
    /// doing nothing.
    #[test]
    fn the_affected_fixture_still_carries_the_defect() {
        let raw: serde_json::Value = serde_json::from_str(AFFECTED_REPORT).unwrap();
        let first = &raw["sheets"][0]["violations"][0]["items"][0]["pos"];
        assert_eq!(first["x"].as_f64(), Some(0.6985));
        assert_eq!(first["y"].as_f64(), Some(1.8034));
        let (x, y, _) = text_report_items(AFFECTED_TEXT_REPORT)[0].clone();
        assert_eq!((x, y), (69.85, 180.34));
    }

    /// A fixed KiCad's numbers are already right; touching them would be the
    /// same bug with the sign flipped.
    #[test]
    fn a_fixed_kicads_coordinates_are_passed_through_untouched() {
        let raw: serde_json::Value = serde_json::from_str(FIXED_REPORT).unwrap();
        let report = parse_erc_json(&raw).unwrap();

        assert_eq!(report.coordinates.status, ErcCoordinateStatus::Verbatim);
        assert_eq!(
            report.coordinates.kicad_version.as_deref(),
            Some(FIRST_FIXED_KICAD)
        );
        assert_eq!(report.coordinates.scale_applied, None);

        // Two oracles, neither of them this crate. The fixed JSON report has
        // to agree with the text report of its own run — same binary, but a
        // writer the fix did not touch — and with the 10.0.6 text report,
        // written months earlier by a different binary. Nothing but the true
        // geometry satisfies both.
        let own_oracle = text_report_items(FIXED_TEXT_REPORT);
        let affected_oracle = text_report_items(AFFECTED_TEXT_REPORT);
        assert_eq!(
            own_oracle, affected_oracle,
            "the fix did not touch the text writer, so both releases report the same geometry"
        );

        let items = reported_items(&report.violations);
        assert_eq!(items.len(), own_oracle.len());
        for (item, (x, y, _)) in items.iter().zip(&own_oracle) {
            let pos = item
                .pos
                .as_ref()
                .expect("every item in this report has one");
            assert!((pos.x - x).abs() < 1e-9 && (pos.y - y).abs() < 1e-9);
            assert!(item.kicad_reported_pos.is_none());
        }
    }

    /// Known limitation, outside the supported contract by maintainer decision
    /// on #541: only released builds are covered. An unreleased 10.0-branch
    /// build writes true coordinates but stamps them `10.0.6`, so they are
    /// scaled like an affected release. Pinned so the limit cannot change
    /// unnoticed in either direction.
    #[test]
    fn an_unreleased_branch_build_stamped_as_the_affected_release_is_scaled() {
        let raw: serde_json::Value = serde_json::from_str(UNRELEASED_BRANCH_REPORT).unwrap();
        assert_eq!(raw["kicad_version"], "10.0.6");
        let report = parse_erc_json(&raw).unwrap();
        assert_eq!(report.coordinates.status, ErcCoordinateStatus::Corrected);
        assert_eq!(report.coordinates.scale_applied, Some(100.0));

        let oracle = text_report_items(AFFECTED_TEXT_REPORT);
        let items = reported_items(&report.violations);
        assert_eq!(items.len(), oracle.len());
        for (item, (x, y, _)) in items.iter().zip(&oracle) {
            let pos = item
                .pos
                .as_ref()
                .expect("every item in this report has one");
            assert!(
                (pos.x - x * 100.0).abs() < 1e-6 && (pos.y - y * 100.0).abs() < 1e-6,
                "{} reported at ({}, {}), expected 100x the true ({x}, {y})",
                item.description,
                pos.x,
                pos.y
            );
        }
    }

    /// Three ways a version cannot be placed against the fix. None of them may
    /// produce a location — a coordinate that might be 100× out cannot be told
    /// from a true one by the caller — and all of them keep KiCad's own number.
    #[test]
    fn an_unclassifiable_version_withholds_the_location_and_keeps_kicads_number() {
        let mut raw: serde_json::Value = serde_json::from_str(AFFECTED_REPORT).unwrap();
        for version in [
            serde_json::Value::Null,
            // A development build of the branch the fix landed on mid-cycle:
            // it reached master and 10.0 on the same day, so 10.99 alone
            // cannot date the build.
            serde_json::json!("10.99.0"),
            serde_json::json!("10.0"),
            serde_json::json!("10.0.6-rc1"),
        ] {
            match &version {
                serde_json::Value::Null => {
                    raw.as_object_mut().unwrap().remove("kicad_version");
                }
                version => raw["kicad_version"] = version.clone(),
            }

            let report = parse_erc_json(&raw).unwrap();
            assert_eq!(
                report.coordinates.status,
                ErcCoordinateStatus::Withheld,
                "{version:?}"
            );
            assert_eq!(report.coordinates.scale_applied, None, "{version:?}");
            assert!(
                report.coordinates.reason.contains("kicad_reported_x"),
                "the reason has to say where the number went: {}",
                report.coordinates.reason
            );

            for item in reported_items(&report.violations) {
                assert!(item.pos.is_none(), "{version:?}");
            }
            let first = reported_items(&report.violations)[0]
                .kicad_reported_pos
                .expect("KiCad's own number is kept for diagnosis");
            assert_eq!((first.x, first.y), (0.6985, 1.8034), "{version:?}");
        }
    }

    /// The boundary itself, stated as the release notes state it rather than
    /// as the code spells it.
    #[test]
    fn the_correction_covers_every_release_before_the_upstream_fix() {
        // 9.99 is the development branch that became 10.0, so it is wholly
        // before the fix; 11.99 became 12.0 and is wholly after. Only 10.99,
        // the branch the fix landed on, is undatable — see the test above.
        for affected in ["8.0.0", "9.0.0", "9.99.0", "10.0.0", "10.0.5", "10.0.6"] {
            assert_eq!(
                classify_erc_coordinates(Some(affected)).status,
                ErcCoordinateStatus::Corrected,
                "{affected}"
            );
        }
        for fixed in [FIRST_FIXED_KICAD, "10.0.8", "10.1.0", "11.0.0", "11.99.0"] {
            assert_eq!(
                classify_erc_coordinates(Some(fixed)).status,
                ErcCoordinateStatus::Verbatim,
                "{fixed}"
            );
        }
    }

    /// What kicad-cli 10.0.5 writes for a schematic with nothing wrong: the
    /// root sheet is always listed and always carries a `violations` array.
    #[test]
    fn a_clean_report_is_an_empty_list() {
        let clean: serde_json::Value = serde_json::from_str(CLEAN_REPORT).unwrap();
        assert!(parse_erc_json(&clean).unwrap().violations.is_empty());
        let hierarchy = serde_json::json!({
            "$schema": "https://schemas.kicad.org/erc.v1.json",
            "kicad_version": "10.0.5",
            "sheets": [
                { "path": "/", "uuid_path": "/a", "violations": [] },
                { "path": "/ampli_ht_vertical/", "uuid_path": "/a/b", "violations": [] }
            ]
        });
        assert!(parse_erc_json(&hierarchy).unwrap().violations.is_empty());
    }

    /// Zero violations is what a clean schematic looks like, so a report of
    /// any other shape must be an error and must say what was wrong with it
    /// (#581). This used to be pinned the other way round.
    #[test]
    fn reports_of_another_shape_are_refused_not_read_as_clean() {
        for (report, names) in [
            (serde_json::json!({}), "'sheets'"),
            // DRC-shaped input (top-level violations) is not an ERC report.
            (
                serde_json::json!({ "violations": [{ "severity": "error" }] }),
                "top-level keys: violations",
            ),
            (serde_json::json!({ "sheets": "not an array" }), "'sheets'"),
            (serde_json::json!([]), "not an object"),
            (serde_json::json!({ "sheets": [] }), "no sheets"),
            (
                serde_json::json!({ "sheets": [{ "path": "/power/" }] }),
                "sheet '/power/'",
            ),
            (
                serde_json::json!({ "sheets": [
                    { "path": "/", "violations": [] },
                    { "violations": "not an array" }
                ] }),
                "sheet #1",
            ),
        ] {
            let error =
                parse_erc_json(&report).expect_err("an unrecognised report is not a clean result");
            let message = format!("{error:#}");
            assert!(message.contains(names), "{report}: {message}");
        }
    }

    /// The same refusal through the real invocation path, with a stand-in
    /// kicad-cli that exits 0 and writes a report of the wrong shape.
    #[tokio::test]
    async fn run_erc_refuses_an_unrecognised_report_and_cleans_up() {
        for (stem, report) in [
            ("erc-empty-object", "{}"),
            ("erc-drc-shaped", r#"{"violations":[]}"#),
        ] {
            let project = tempfile::tempdir().unwrap();
            let scratch = tempfile::tempdir().unwrap();
            let control = tempfile::tempdir().unwrap();
            let schematic = project.path().join("clock.kicad_sch");
            std::fs::write(&schematic, "(kicad_sch)").unwrap();
            let observed = control.path().join("observed.txt");
            let cli = erc_cli(control.path(), stem, &observed, Some(report), 0);

            let error =
                run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path()))
                    .await
                    .expect_err("a report of the wrong shape is not zero violations");
            assert!(format!("{error:#}").contains("'sheets'"), "{error:#}");
            assert_empty(scratch.path());
        }
    }

    #[tokio::test]
    async fn run_erc_missing_report_returns_typed_error_with_diagnostics_and_cleans_up() {
        let project = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let control = tempfile::tempdir().unwrap();
        let schematic = project.path().join("clock.kicad_sch");
        std::fs::write(
            &schematic,
            include_bytes!("../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch"),
        )
        .unwrap();
        let cli = test_support::write_script(
            control.path(),
            "erc-missing-report",
            "#!/bin/sh\nprintf 'Found 0 violations\\nSaved ERC Report to %s\\n' \"$4\"\nexit 0\n",
            "@echo off\r\necho Found 0 violations\r\necho Saved ERC Report to %~4\r\nexit /b 0\r\n",
        );

        let error = run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path()))
            .await
            .expect_err("a missing temporary ERC report is not success");
        let missing = error
            .downcast_ref::<CliReportMissingError>()
            .expect("must return CliReportMissingError");
        assert_eq!(missing.check, "ERC");
        assert!(missing.path.starts_with(scratch.path()));
        assert!(
            missing.diagnostics.contains("Found 0 violations"),
            "{}",
            missing.diagnostics
        );
        assert_empty(scratch.path());

        let silent_cli = test_support::write_script(
            control.path(),
            "erc-silent-missing-report",
            "#!/bin/sh\nexit 0\n",
            "@exit /b 0\r\n",
        );
        let error = run_erc_with_temp_root(
            silent_cli.to_str().unwrap(),
            &schematic,
            Some(scratch.path()),
        )
        .await
        .expect_err("a silent missing temporary ERC report is not success");
        let missing = error
            .downcast_ref::<CliReportMissingError>()
            .expect("must return CliReportMissingError");
        assert_eq!(missing.diagnostics, "no diagnostic output");
        assert_empty(scratch.path());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_erc_non_utf8_report_is_not_misreported_as_missing() {
        let project = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let control = tempfile::tempdir().unwrap();
        let schematic = project.path().join("clock.kicad_sch");
        std::fs::write(
            &schematic,
            include_bytes!("../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch"),
        )
        .unwrap();
        let cli = test_support::write_script(
            control.path(),
            "erc-bad-utf8",
            "#!/bin/sh\nprintf '\\377' > \"$4\"\nexit 0\n",
            "",
        );

        let error = run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path()))
            .await
            .expect_err("invalid UTF-8 report must fail");
        assert!(
            error.downcast_ref::<CliReportMissingError>().is_none(),
            "unreadable report must not be classified as missing: {error:#}"
        );
        let text = format!("{error:#}");
        assert!(
            text.contains("failed to read temporary ERC report"),
            "{text}"
        );
        assert!(!text.contains("not found"), "{text}");
        assert_empty(scratch.path());
    }
}

#[cfg(test)]
mod artifact_verification_tests {
    use super::*;

    #[tokio::test]
    async fn missing_and_empty_artifacts_are_not_successes() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pdf");
        let error = verify_nonempty_file(&missing, "test PDF")
            .await
            .expect_err("missing file must fail");
        assert!(error.to_string().contains("did not create"));

        let empty = dir.path().join("empty.pdf");
        std::fs::write(&empty, []).unwrap();
        let error = verify_nonempty_file(&empty, "test PDF")
            .await
            .expect_err("empty file must fail");
        assert!(error.to_string().contains("empty file"));

        let real = dir.path().join("real.pdf");
        std::fs::write(&real, b"%PDF-test").unwrap();
        assert_eq!(verify_nonempty_file(&real, "test PDF").await.unwrap(), 9);
    }

    #[tokio::test]
    async fn stale_destination_cannot_satisfy_a_new_export() {
        let dir = tempfile::tempdir().unwrap();
        let cli = test_support::noop_cli(dir.path());
        let schematic = dir.path().join("clock.kicad_sch");
        let destination = dir.path().join("clock.pdf");
        std::fs::write(&schematic, "placeholder").unwrap();
        std::fs::write(&destination, "stale-but-nonempty").unwrap();

        let error = export_schematic_pdf(
            cli.to_str().unwrap(),
            &schematic,
            &destination,
            &SchematicPdfOptions::default(),
        )
        .await
        .expect_err("the current invocation produced no artifact");

        assert!(error.to_string().contains("did not create"), "{error:#}");
        assert_eq!(
            std::fs::read_to_string(destination).unwrap(),
            "stale-but-nonempty",
            "a failed export must preserve the previous artifact"
        );
    }

    #[tokio::test]
    async fn publishing_replaces_a_file_with_the_longest_name_and_leaves_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        // 255 bytes, the longest name common filesystems take.
        let destination = dir.path().join(format!("{}.svg", "a".repeat(251)));
        for content in ["first", "second"] {
            publish_verified_bytes(&destination, content.as_bytes(), "test")
                .await
                .unwrap();
            assert_eq!(std::fs::read_to_string(&destination).unwrap(), content);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_read_only_file_is_replaced_unless_another_program_holds_it() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;

        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("board.svg");
        std::fs::write(&destination, "previous").unwrap();
        let mut permissions = std::fs::metadata(&destination).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&destination, permissions).unwrap();

        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&destination)
            .unwrap();
        let error = publish_verified_bytes(&destination, b"new", "test")
            .await
            .unwrap_err();
        assert!(error.is::<OutputReplaceError>(), "{error:#}");
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), "previous");
        let read_only = std::fs::metadata(&destination).unwrap().permissions();
        assert!(read_only.readonly(), "a failed export must change nothing");
        drop(held);

        publish_verified_bytes(&destination, b"new", "test")
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), "new");
    }

    /// A client that disconnects drops the export at whatever step it waits on.
    #[cfg(windows)]
    #[test]
    fn a_cancelled_export_leaves_a_read_only_file_read_only() {
        use std::future::Future;
        use std::os::windows::fs::OpenOptionsExt;
        use std::task::Poll;
        const FILE_SHARE_READ: u32 = 1;

        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged.svg");
        let destination = dir.path().join("board.svg");
        std::fs::write(&staged, "new").unwrap();
        std::fs::write(&destination, "previous").unwrap();
        let mut permissions = std::fs::metadata(&destination).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&destination, permissions.clone()).unwrap();
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&destination)
            .unwrap();

        let mut finished = false;
        for polls_allowed in 1..=20 {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            finished = runtime.block_on(async {
                let mut publish =
                    std::pin::pin!(publish_verified_file(&staged, &destination, "test"));
                let mut polls = 0;
                std::future::poll_fn(|context| {
                    polls += 1;
                    match publish.as_mut().poll(context) {
                        Poll::Ready(result) => {
                            assert!(result.unwrap_err().is::<OutputReplaceError>());
                            Poll::Ready(true)
                        }
                        Poll::Pending if polls == polls_allowed => Poll::Ready(false),
                        Poll::Pending => Poll::Pending,
                    }
                })
                .await
            });
            // Waits for a blocking step that already started.
            drop(runtime);
            let left = std::fs::metadata(&destination).unwrap().permissions();
            let still_read_only = left.readonly();
            std::fs::set_permissions(&destination, permissions.clone()).unwrap();
            assert!(still_read_only, "cancelled after {polls_allowed} polls");
            if finished {
                break;
            }
        }
        assert!(finished, "the export never ran to its end");
    }

    #[tokio::test]
    async fn a_missing_svg_root_is_an_error_and_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cli = test_support::noop_cli(dir.path());
        let schematic = dir.path().join("clock.kicad_sch");
        let out_dir = dir.path().join("out");
        let stale_stem = out_dir.join("clock.svg");
        let destination = out_dir.join("Board.svg");
        std::fs::create_dir_all(&out_dir).unwrap();
        std::fs::write(&schematic, "placeholder").unwrap();
        std::fs::write(&stale_stem, "stale-but-nonempty").unwrap();

        let error = export_schematic_svg(
            cli.to_str().unwrap(),
            &schematic,
            &destination,
            &SchematicSvgOptions::default(),
        )
        .await
        .expect_err("the current invocation produced no artifact");

        assert!(error.to_string().contains("did not create"), "{error:#}");
        assert!(
            !destination.exists(),
            "a failed export must publish nothing"
        );
        assert_eq!(
            std::fs::read_to_string(stale_stem).unwrap(),
            "stale-but-nonempty",
            "a stale stem file in the output directory must not satisfy or be touched by a failed export"
        );
    }

    #[tokio::test]
    async fn a_directory_destination_is_refused_without_replacing_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let cli = test_support::schematic_only_cli(dir.path());
        let schematic = dir.path().join("clock.kicad_sch");
        let destination = dir.path().join("clock.pdf");
        std::fs::write(&schematic, "placeholder").unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        let sentinel = destination.join("keep.txt");
        std::fs::write(&sentinel, "do-not-delete").unwrap();

        let error = export_schematic_pdf(
            cli.to_str().unwrap(),
            &schematic,
            &destination,
            &SchematicPdfOptions::default(),
        )
        .await
        .expect_err("a directory destination must be refused before publication");

        assert!(
            error
                .to_string()
                .contains("must name a file, not a directory"),
            "{error:#}"
        );
        assert!(
            destination.is_dir(),
            "existing directory at destination must survive"
        );
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            "do-not-delete",
            "directory contents must survive staging cleanup"
        );
    }
}

#[cfg(test)]
mod gerber_export_tests {
    use super::*;

    #[test]
    fn requested_layers_reach_kicad_as_one_csv_argument() {
        let args = gerber_args(
            "/out/gerbers",
            "/tmp/board.kicad_pcb",
            "F.Cu,In1.Cu,B.Cu,F.Mask,B.Mask,Edge.Cuts",
            true,
        );
        let layers = args
            .iter()
            .position(|argument| *argument == "--layers")
            .map(|index| args[index + 1]);
        assert_eq!(layers, Some("F.Cu,In1.Cu,B.Cu,F.Mask,B.Mask,Edge.Cuts"));
        assert_eq!(args.last().copied(), Some("/tmp/board.kicad_pcb"));
    }

    #[test]
    fn empty_layer_selection_keeps_the_flag_absent() {
        let args = gerber_args("/out", "/tmp/board.kicad_pcb", "", false);
        assert!(!args.contains(&"--layers"));
    }
}

#[cfg(test)]
mod position_export_tests {
    use super::*;

    fn flag<'a>(args: &'a [&str], name: &str) -> Option<&'a str> {
        args.iter()
            .position(|argument| *argument == name)
            .map(|index| args[index + 1])
    }

    #[test]
    fn csv_units_and_side_reach_kicad_cli() {
        let args = position_args(
            "/out/positions.csv",
            "/tmp/board.kicad_pcb",
            "csv",
            "mm",
            "back",
            false,
        );
        assert_eq!(flag(&args, "--format"), Some("csv"));
        assert_eq!(flag(&args, "--units"), Some("mm"));
        assert_eq!(flag(&args, "--side"), Some("back"));
        assert_eq!(args.last().copied(), Some("/tmp/board.kicad_pcb"));
    }

    #[test]
    fn gerber_position_export_does_not_claim_a_units_flag() {
        let args = position_args(
            "/out/positions.gbr",
            "/tmp/board.kicad_pcb",
            "gerber",
            "mm",
            "front",
            false,
        );
        assert_eq!(flag(&args, "--format"), Some("gerber"));
        assert_eq!(flag(&args, "--side"), Some("front"));
        assert_eq!(flag(&args, "--units"), None);
    }

    #[test]
    fn dnp_exclusion_reaches_kicad_cli_only_when_requested() {
        let excluded = position_args(
            "/out/positions.csv",
            "/board.kicad_pcb",
            "csv",
            "mm",
            "both",
            true,
        );
        let included = position_args(
            "/out/positions.csv",
            "/board.kicad_pcb",
            "csv",
            "mm",
            "both",
            false,
        );
        assert!(excluded.contains(&"--exclude-dnp"));
        assert!(!included.contains(&"--exclude-dnp"));
    }
}

#[cfg(test)]
mod drill_export_tests {
    use super::*;

    /// Non-plated holes must come out as their own Excellon file. The merged
    /// default marks them with nothing but an `#@! TA.AperFunction` comment,
    /// which most fab-side Excellon readers discard — so a connector flange or
    /// mounting hole arrives plated.
    #[test]
    fn drill_export_separates_plated_from_non_plated_holes() {
        let args = drill_args("/out/gerbers", "/tmp/board.kicad_pcb");
        assert!(
            args.contains(&"--excellon-separate-th"),
            "NPTH holes need their own file: {args:?}"
        );
    }

    /// `--output` is a directory. Passing a filename makes kicad-cli create a
    /// directory with that name and write the real drill files inside it.
    #[test]
    fn drill_export_output_is_the_directory_it_was_given() {
        let args = drill_args("/out/gerbers", "/tmp/board.kicad_pcb");
        let output = args
            .iter()
            .position(|a| *a == "--output")
            .map(|i| args[i + 1])
            .expect("--output");
        assert_eq!(output, "/out/gerbers");
        assert_eq!(args.last().copied(), Some("/tmp/board.kicad_pcb"));
    }

    #[tokio::test]
    async fn drill_files_are_collected_sorted_and_filtered_by_extension() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["board-PTH.drl", "board-NPTH.drl", "board-drl_map.pdf"] {
            std::fs::write(dir.path().join(name), "non-empty").unwrap();
        }
        let files = drill_files_in(dir.path()).await;
        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, ["board-NPTH.drl", "board-PTH.drl"]);
    }

    /// Some kicad-cli versions read directory-vs-file from the trailing
    /// separator alone, so the directory argument carries one.
    #[test]
    fn drill_output_directory_argument_ends_in_a_separator() {
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            drill_output_dir_arg("/out/gerbers"),
            format!("/out/gerbers{sep}")
        );
    }

    /// Already separator-terminated input must not grow a second one, and an
    /// empty path must not become a bare separator — that would be the root.
    #[test]
    fn drill_output_directory_argument_is_idempotent_and_skips_empty() {
        assert_eq!(drill_output_dir_arg("/out/gerbers/"), "/out/gerbers/");
        assert_eq!(drill_output_dir_arg(r"C:\out\gerbers\"), r"C:\out\gerbers\");
        assert_eq!(drill_output_dir_arg(""), "");
    }
}

#[cfg(test)]
mod bom_export_tests {
    use super::*;

    /// Custom schematic fields are the whole point of a fab BOM: without
    /// `--fields` kicad-cli emits only Reference,Value,Footprint,QUANTITY,DNP
    /// and an MPN column never reaches the manufacturer.
    #[test]
    fn requested_fields_and_labels_reach_kicad_cli() {
        let options = BomOptions {
            fields: Some("Reference,Value,Footprint,MPN,${QUANTITY}"),
            labels: Some("Refs,Value,Footprint,MPN,Qty"),
            group_by: Some("Value,Footprint"),
            exclude_dnp: false,
        };
        let args = bom_args("/out/bom.csv", "/tmp/board.kicad_sch", &options);
        let flag = |name: &str| {
            args.iter()
                .position(|a| *a == name)
                .map(|i| args[i + 1])
                .unwrap_or_else(|| panic!("{name} missing from {args:?}"))
        };
        assert_eq!(
            flag("--fields"),
            "Reference,Value,Footprint,MPN,${QUANTITY}"
        );
        assert_eq!(flag("--labels"), "Refs,Value,Footprint,MPN,Qty");
        assert_eq!(flag("--group-by"), "Value,Footprint");
        assert_eq!(flag("--output"), "/out/bom.csv");
        assert_eq!(args.last().copied(), Some("/tmp/board.kicad_sch"));
    }

    /// `exclude_dnp` has been in the export_bom schema (default true) since the
    /// tool shipped, but the handler never read it and the flag was never sent.
    #[test]
    fn exclude_dnp_is_passed_only_when_asked_for() {
        let on = BomOptions {
            exclude_dnp: true,
            ..Default::default()
        };
        assert!(bom_args("/out/bom.csv", "/s.kicad_sch", &on).contains(&"--exclude-dnp"));

        let off = BomOptions::default();
        assert!(!bom_args("/out/bom.csv", "/s.kicad_sch", &off).contains(&"--exclude-dnp"));
    }

    /// Defaults must reproduce the previous argv exactly, so a caller that
    /// wants KiCAD's own BOM keeps getting it.
    #[test]
    fn default_options_are_the_bare_kicad_cli_invocation() {
        let args = bom_args("/out/bom.csv", "/s.kicad_sch", &BomOptions::default());
        assert_eq!(
            args,
            [
                "sch",
                "export",
                "bom",
                "--output",
                "/out/bom.csv",
                "/s.kicad_sch"
            ]
        );
    }

    /// JLCPCB compares individual BOM references with individual CPL rows; a
    /// KiCad range such as C3-C18 is one opaque, unmatched designator there.
    #[test]
    fn an_empty_reference_range_delimiter_reaches_kicad_cli() {
        let options = BomOptions::default();
        let args =
            bom_args_with_ref_range_delimiter("/out/bom.csv", "/s.kicad_sch", &options, Some(""));
        let index = args
            .iter()
            .position(|arg| *arg == "--ref-range-delimiter")
            .expect("range delimiter flag");
        assert_eq!(args[index + 1], "");

        let without_guard = bom_args("/out/bom.csv", "/s.kicad_sch", &BomOptions::default());
        assert!(!without_guard.contains(&"--ref-range-delimiter"));
    }
}

#[cfg(test)]
mod drc_ownership_tests {
    //! Issue #413: a `copper_edge_clearance` item reads the same whether the
    //! offending `Edge.Cuts` geometry is the board outline or a cutout a
    //! footprint carries in its own artwork, and the two need opposite repairs.
    //!
    //! Footprint ownership is not a false positive. J1's circles below are real
    //! cutouts in real copper; naming their owner says *edit the footprint*
    //! rather than *move the part*, nothing more.
    //!
    //! The fixture pair's provenance — which bytes KiCad wrote and which were
    //! added by hand — is in `tests/fixtures/drc_ownership_j1.README.md`.

    use super::*;

    const BOARD: &str =
        include_str!("../../../copperpour-core/tests/fixtures/drc_ownership_j1.kicad_pcb");
    const REPORT: &str =
        include_str!("../../../copperpour-core/tests/fixtures/drc_ownership_j1.drc.json");

    /// UUIDs KiCad itself wrote, quoted from the fixture.
    const J1_FOOTPRINT: &str = "b432574a-bdcd-4387-8d5e-65f34938c3a0";
    const J1_PEG_CIRCLE: &str = "7b970478-1e4a-48b6-b01a-35348027ca5e";
    const J1_PAD_1: &str = "5bc25fc3-1886-4e08-a602-7e08cc66255e";
    /// UUIDs of the hand-added board-level items (see the fixture README).
    const BOARD_OUTLINE: &str = "e0000000-0000-4000-8000-000000000004";
    const BOARD_SILK: &str = "50000000-0000-4000-8000-000000000001";
    const UNKNOWN: &str = "ffffffff-ffff-4fff-8fff-ffffffffffff";

    fn enriched() -> DrcReport {
        let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
        let mut report = parse_drc_report(&raw).unwrap();
        enrich_drc_items(&mut report, BOARD);
        report
    }

    fn by_uuid<'a>(report: &'a DrcReport, uuid: &str) -> &'a ReportItem {
        report
            .all()
            .flat_map(|violation| violation.items.iter())
            .find(|item| item.uuid.as_deref() == Some(uuid))
            .unwrap_or_else(|| panic!("no report item carries uuid {uuid}"))
    }

    fn footprint_j1() -> ItemOwner {
        ItemOwner::Footprint {
            reference: Some("J1".to_string()),
            uuid: Some(J1_FOOTPRINT.to_string()),
        }
    }

    /// The reported case. `"Circle of J1 on Edge.Cuts"` is prose; the structured
    /// answer has to come from the board, and it has to say J1.
    #[test]
    fn a_footprint_owned_edge_cuts_circle_names_its_footprint() {
        let report = enriched();
        let circle = by_uuid(&report, J1_PEG_CIRCLE);

        assert_eq!(circle.description, "Circle of J1 on Edge.Cuts");
        assert_eq!(circle.ownership_status, Some(OwnershipStatus::Resolved));
        assert_eq!(circle.item_kind.as_deref(), Some("fp_circle"));
        assert_eq!(circle.layer.as_deref(), Some("Edge.Cuts"));
        assert_eq!(circle.owner, Some(Some(footprint_j1())));
    }

    /// The other half of the violation. Pad and cutout belonging to the same
    /// footprint is exactly what makes "move J1" the wrong advice: they move
    /// together, so their mutual clearance cannot change.
    #[test]
    fn a_pad_names_the_footprint_that_carries_it() {
        let report = enriched();
        let pad = by_uuid(&report, J1_PAD_1);

        assert_eq!(pad.description, "Pad 1 [GND] of J1 on F.Cu");
        assert_eq!(pad.ownership_status, Some(OwnershipStatus::Resolved));
        assert_eq!(pad.item_kind.as_deref(), Some("pad"));
        assert_eq!(pad.owner, Some(Some(footprint_j1())));

        let circle = by_uuid(&report, J1_PEG_CIRCLE);
        assert_eq!(
            pad.owner, circle.owner,
            "same footprint owns both items of this violation"
        );
    }

    /// The board's real outline sits beside J1's cutouts on the same layer,
    /// with the same node shape. Only ownership separates them.
    #[test]
    fn the_boards_own_outline_is_board_owned() {
        let report = enriched();
        let outline = by_uuid(&report, BOARD_OUTLINE);

        assert_eq!(outline.ownership_status, Some(OwnershipStatus::Resolved));
        assert_eq!(outline.item_kind.as_deref(), Some("gr_line"));
        assert_eq!(outline.layer.as_deref(), Some("Edge.Cuts"));
        assert_eq!(outline.owner, Some(Some(ItemOwner::Board)));

        let circle = by_uuid(&report, J1_PEG_CIRCLE);
        assert_eq!(outline.layer, circle.layer, "same layer, opposite remedy");
        assert_ne!(outline.owner, circle.owner);
    }

    /// An unrelated board graphic, on a different layer, is board-owned too —
    /// ownership follows the tree, not the layer.
    #[test]
    fn an_unrelated_board_graphic_is_board_owned() {
        let report = enriched();
        let silk = by_uuid(&report, BOARD_SILK);

        assert_eq!(silk.ownership_status, Some(OwnershipStatus::Resolved));
        assert_eq!(silk.layer.as_deref(), Some("F.SilkS"));
        assert_eq!(silk.owner, Some(Some(ItemOwner::Board)));
    }

    /// KiCad reported an item with no `uuid`. There is nothing to look up, so
    /// the answer is "unresolved", said out loud — never a board default.
    #[test]
    fn an_item_without_a_uuid_stays_explicitly_unresolved() {
        let report = enriched();
        let orphan = report
            .all()
            .flat_map(|violation| violation.items.iter())
            .find(|item| item.uuid.is_none())
            .expect("the fixture carries one item with no uuid");

        assert_eq!(orphan.ownership_status, Some(OwnershipStatus::UuidMissing));
        assert_eq!(orphan.owner, Some(None), "explicitly null, not board");
        assert_eq!(orphan.item_kind, None);
        assert_eq!(orphan.layer, None);
        assert_eq!(
            serde_json::to_value(orphan).unwrap()["owner"],
            serde_json::Value::Null
        );
    }

    /// A UUID the board does not carry — a stale report, or a board saved after
    /// the run. Also unresolved, and distinguishable from the case above.
    #[test]
    fn an_unknown_uuid_stays_explicitly_unresolved() {
        let report = enriched();
        let stale = by_uuid(&report, UNKNOWN);

        assert_eq!(stale.ownership_status, Some(OwnershipStatus::NotFound));
        assert_eq!(stale.owner, Some(None), "explicitly null, not board");
        assert_eq!(stale.item_kind, None);
    }

    #[test]
    fn a_duplicate_uuid_is_ambiguous_not_file_order_truth() {
        let duplicated = BOARD.replace(BOARD_OUTLINE, J1_PEG_CIRCLE);
        let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
        let mut report = parse_drc_report(&raw).unwrap();
        enrich_drc_items(&mut report, &duplicated);

        let item = by_uuid(&report, J1_PEG_CIRCLE);
        assert_eq!(item.ownership_status, Some(OwnershipStatus::Ambiguous));
        assert_eq!(item.owner, Some(None));
        assert_eq!(item.item_kind, None);
        assert_eq!(item.layer, None);
    }

    /// No ownership answer is ever derived from `"Circle of J1"`. Rename every
    /// reference designator in the board and the same items stop resolving to a
    /// footprint reference, because only the UUID index is consulted.
    #[test]
    fn ownership_never_comes_from_the_description() {
        let renamed = BOARD.replace("\"Reference\" \"J1\"", "\"Reference\" \"J9\"");
        assert_ne!(renamed, BOARD, "the fixture must contain J1's reference");

        let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
        let mut report = parse_drc_report(&raw).unwrap();
        enrich_drc_items(&mut report, &renamed);

        let circle = by_uuid(&report, J1_PEG_CIRCLE);
        assert_eq!(
            circle.description, "Circle of J1 on Edge.Cuts",
            "KiCad's prose is passed through untouched"
        );
        assert_eq!(
            circle.owner,
            Some(Some(ItemOwner::Footprint {
                reference: Some("J9".to_string()),
                uuid: Some(J1_FOOTPRINT.to_string()),
            })),
            "the reference comes from the board, never from the description"
        );
    }

    /// The raw KiCad text is API. Enrichment is additive or it is a breaking
    /// change wearing a feature's clothes.
    #[test]
    fn the_raw_kicad_fields_are_untouched() {
        let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
        let plain = parse_drc_report(&raw).unwrap();
        let report = enriched();

        for (before, after) in plain.all().zip(report.all()) {
            assert_eq!(before.description, after.description);
            assert_eq!(before.rule, after.rule);
            assert_eq!(before.severity, after.severity);
            assert_eq!(before.items.len(), after.items.len());
            for (before, after) in before.items.iter().zip(after.items.iter()) {
                assert_eq!(before.description, after.description);
                assert_eq!(before.uuid, after.uuid);
                assert_eq!(
                    before.pos.map(|p| (p.x, p.y)),
                    after.pos.map(|p| (p.x, p.y))
                );
            }
        }
    }

    /// The exact JSON a caller sees. Named fields, `owner: null` where
    /// unresolved, and nothing removed from what shipped before.
    #[test]
    fn the_response_shape_is_additive() {
        let report = enriched();

        assert_eq!(
            serde_json::to_value(by_uuid(&report, J1_PEG_CIRCLE)).unwrap(),
            serde_json::json!({
                "description": "Circle of J1 on Edge.Cuts",
                "pos": { "x": 136.19, "y": 93.375 },
                "uuid": J1_PEG_CIRCLE,
                "ownership_status": "resolved",
                "item_kind": "fp_circle",
                "layer": "Edge.Cuts",
                "owner": { "kind": "footprint", "reference": "J1", "uuid": J1_FOOTPRINT },
            })
        );
        assert_eq!(
            serde_json::to_value(by_uuid(&report, BOARD_OUTLINE)).unwrap(),
            serde_json::json!({
                "description": "Segment on Edge.Cuts",
                "pos": { "x": 120.0, "y": 100.0 },
                "uuid": BOARD_OUTLINE,
                "ownership_status": "resolved",
                "item_kind": "gr_line",
                "layer": "Edge.Cuts",
                "owner": { "kind": "board" },
            })
        );
        assert_eq!(
            serde_json::to_value(by_uuid(&report, UNKNOWN)).unwrap(),
            serde_json::json!({
                "description": "Track [SDA] on F.Cu",
                "pos": { "x": 159.9, "y": 57.0 },
                "uuid": UNKNOWN,
                "ownership_status": "not_found",
                "owner": serde_json::Value::Null,
            })
        );
    }

    /// ERC shares `ReportItem` and has no board to index. Its items must
    /// serialise exactly as they did before this change.
    #[test]
    fn erc_items_carry_no_ownership_fields() {
        let item = parse_report_item(&serde_json::json!({
            "description": "Symbol R1 Pin 1",
            "pos": { "x": 1.0, "y": 2.0 },
            "uuid": "erc-item"
        }));

        assert_eq!(
            serde_json::to_value(&item).unwrap(),
            serde_json::json!({
                "description": "Symbol R1 Pin 1",
                "pos": { "x": 1.0, "y": 2.0 },
                "uuid": "erc-item",
            }),
            "an unenriched item must not grow keys"
        );

        let no_uuid = parse_report_item(&serde_json::json!({ "description": "Pin" }));
        assert_eq!(
            serde_json::to_value(&no_uuid).unwrap(),
            serde_json::json!({ "description": "Pin", "pos": serde_json::Value::Null })
        );
    }

    /// `unconnected_items` and `schematic_parity` are DRC findings too. Missing
    /// them would reintroduce the split this change exists to close.
    #[test]
    fn every_drc_category_is_enriched() {
        let raw: serde_json::Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/drc_report_kicad10.json"
        ))
        .unwrap();
        let mut report = parse_drc_report(&raw).unwrap();
        assert!(!report.unconnected_items.as_ref().unwrap().is_empty());
        report
            .schematic_parity
            .as_mut()
            .expect("fixture must expose the category")
            .push(DrcViolation {
                severity: "error".to_string(),
                description: "constructed parity finding".to_string(),
                rule: "schematic_parity".to_string(),
                pos: None,
                items: vec![parse_report_item(&serde_json::json!({
                    "description": "constructed parity item",
                    "uuid": UNKNOWN
                }))],
                exclusion_comment: None,
            });
        assert!(!report.schematic_parity.as_ref().unwrap().is_empty());
        enrich_drc_items(&mut report, BOARD);

        let statuses: Vec<_> = report
            .all()
            .flat_map(|violation| violation.items.iter())
            .map(|item| item.ownership_status)
            .collect();
        assert!(!statuses.is_empty());
        assert!(
            statuses.iter().all(|status| status.is_some()),
            "every item of every category is answered: {statuses:?}"
        );
        // That report came from a different board, so nothing resolves — which
        // is the honest answer, not a board default.
        assert!(
            statuses
                .iter()
                .all(|status| *status == Some(OwnershipStatus::NotFound))
        );
    }

    /// A board Copperpour cannot parse must not cost the caller their DRC results,
    /// but the failed enrichment must remain visible in the response.
    #[test]
    fn an_unparseable_board_marks_ownership_unavailable() {
        let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
        let mut report = parse_drc_report(&raw).unwrap();
        enrich_drc_items(&mut report, "");

        let item = by_uuid(&report, J1_PEG_CIRCLE);
        assert_eq!(item.ownership_status, Some(OwnershipStatus::Unavailable));
        assert_eq!(item.owner, Some(None));
        assert!(
            report
                .ownership_diagnostic
                .as_deref()
                .is_some_and(|reason| reason.contains("board did not parse"))
        );
        assert_eq!(
            serde_json::to_value(item).unwrap(),
            serde_json::json!({
                "description": "Circle of J1 on Edge.Cuts",
                "pos": { "x": 136.19, "y": 93.375 },
                "uuid": J1_PEG_CIRCLE,
                "ownership_status": "unavailable",
                "owner": serde_json::Value::Null,
            })
        );
    }

    /// The same assertions against a report `kicad-cli` produces right now,
    /// rather than one committed months ago. Needs a real KiCad, so it is
    /// ignored like the other live tests:
    ///
    ///     cargo test -p copperpour-tool-api --lib drc_ownership -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "needs a real kicad-cli on PATH"]
    async fn run_drc_enriches_items_from_the_board_it_ran_on() {
        let tmp = tempfile::tempdir().unwrap();
        let board = tmp.path().join("drc_ownership_j1.kicad_pcb");
        std::fs::write(&board, BOARD).unwrap();

        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let report = run_drc(&cli, &board, false)
            .await
            .expect("kicad-cli pcb drc on the fixture board");

        let items: Vec<&ReportItem> = report
            .all()
            .flat_map(|violation| violation.items.iter())
            .collect();
        assert!(!items.is_empty(), "the fixture board is not DRC-clean");
        assert!(
            items.iter().all(|item| item.ownership_status.is_some()),
            "run_drc must answer ownership for every item it returns"
        );

        let j1 = ItemOwner::Footprint {
            reference: Some("J1".to_string()),
            uuid: Some(J1_FOOTPRINT.to_string()),
        };
        assert!(
            items
                .iter()
                .any(|item| item.owner == Some(Some(j1.clone()))),
            "J1's own Edge.Cuts cutouts and pads are footprint-owned"
        );
        for item in &items {
            if item.uuid.as_deref() == Some(J1_FOOTPRINT) {
                continue;
            }
            if let Some(Some(ItemOwner::Board)) = &item.owner {
                assert!(
                    item.item_kind.as_deref() != Some("fp_circle"),
                    "a footprint's circle can never be board-owned: {item:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod cli_discovery_tests {
    use super::resolve_cli_executable;
    use std::path::PathBuf;

    /// Empty is the "no kicad-cli" sentinel and must survive resolution:
    /// discovering a real binary here would turn every fixture that says
    /// "unavailable" into one that runs DRC for real on a developer machine.
    #[test]
    fn empty_stays_empty() {
        assert_eq!(resolve_cli_executable(""), PathBuf::from(""));
        assert_eq!(resolve_cli_executable("   "), PathBuf::from(""));
    }

    /// An explicit path to an existing file is used as-is.
    #[test]
    fn an_explicit_existing_path_is_returned_unchanged() {
        let me = std::env::current_exe().expect("test binary path");
        let configured = me.to_string_lossy().to_string();
        assert_eq!(resolve_cli_executable(&configured), me);
    }

    /// An explicit path that does not exist is the user's mistake to see, not
    /// ours to paper over with whatever KiCad happens to be installed.
    #[test]
    fn an_explicit_missing_path_is_not_replaced_by_a_discovered_install() {
        let missing = if cfg!(windows) {
            "C:/definitely/not/here/kicad-cli.exe"
        } else {
            "/definitely/not/here/kicad-cli"
        };
        assert_eq!(resolve_cli_executable(missing), PathBuf::from(missing));
    }

    /// A bare name that resolves to nothing falls through to whatever KiCad is
    /// discoverable, and only with no KiCad anywhere comes back untouched. The
    /// result is never a phantom: it is the input or a file that exists.
    #[test]
    fn a_bare_unresolvable_name_is_the_input_or_a_real_discovered_file() {
        let bogus = "definitely-not-a-real-kicad-cli-binary-4f2a.exe";
        let resolved = resolve_cli_executable(bogus);
        assert!(
            resolved.as_os_str() == bogus || resolved.is_file(),
            "resolved to a path that neither is the input nor exists: {}",
            resolved.display()
        );
    }

    /// The case #460 is about: the bare default name on a machine where KiCad
    /// is installed but not on PATH. Skips silently where KiCad is absent, so
    /// CI on a runner without KiCad does not fail for the wrong reason.
    #[test]
    fn the_bare_default_name_resolves_to_an_installed_kicad_cli() {
        let bare = if cfg!(windows) {
            "kicad-cli.exe"
        } else {
            "kicad-cli"
        };
        let resolved = resolve_cli_executable(bare);
        if resolved.as_os_str() == bare {
            eprintln!("SKIP: no KiCad installation discoverable on this machine");
            return;
        }
        assert!(
            resolved.is_absolute(),
            "resolved to a relative path: {}",
            resolved.display()
        );
        assert!(
            resolved.is_file(),
            "resolved path is not a file: {}",
            resolved.display()
        );
    }
}

#[cfg(test)]
mod creepage_view_tests {
    use super::*;

    const DRU: &str = r#"(version 1)

# Generated: do not edit (a comment with a "(rule" in it)

(rule "mains_8mm"
	(condition "A.NetClass == 'MAINS' && B.NetClass != 'MAINS'")
	(constraint clearance (min 8mm))
	(constraint creepage (min 8mm)))

(rule "only_creepage"
	(condition "A.NetName == '/x(1)'")
	(constraint creepage (min 2mm)))

(rule "fine_pitch"
	(condition "A.memberOfFootprint('U408')")
	(constraint clearance (min 0.125mm)))
"#;

    #[test]
    fn strips_creepage_and_keeps_rules_well_formed() {
        let out = strip_creepage_constraints(DRU).expect("creepage present");
        assert!(!out.contains("creepage"), "{out}");
        assert!(
            !out.contains("only_creepage"),
            "a rule left without constraint goes: {out}"
        );
        assert!(
            out.contains("\t(constraint clearance (min 8mm)))\n\n\n\n(rule \"fine_pitch\""),
            "the mains rule keeps its closing parenthesis: {out}"
        );
        assert!(out.contains("(constraint clearance (min 0.125mm)))"));
        assert!(out.contains("# Generated: do not edit (a comment with a \"(rule\" in it)"));
        assert!(strip_creepage_constraints(&out).is_none());
    }

    #[test]
    fn nothing_to_strip_and_malformed_files_are_left_alone() {
        assert!(
            strip_creepage_constraints("(version 1)\n(rule a (constraint clearance (min 1mm)))\n")
                .is_none()
        );
        assert!(strip_creepage_constraints("(rule a (constraint creepage (min 1mm))").is_none());
        // `creepage` in a condition string is not a constraint.
        assert!(strip_creepage_constraints(
            "(rule a (condition \"A.NetName == '(constraint creepage'\") (constraint clearance (min 1mm)))"
        )
        .is_none());
    }

    #[test]
    fn unbalanced_parentheses_in_strings_and_comments_do_not_count() {
        // A scan that counted these would end with an open expression, give
        // up, and run the full DRC without saying why.
        let in_string = "(version 1)\n(rule \"a\"\n\t(condition \"A.NetName == '/x('\")\n\t(constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
        let out = strip_creepage_constraints(in_string).expect("strips despite the string");
        assert!(!out.contains("creepage"), "{out}");
        assert!(out.contains("(condition \"A.NetName == '/x('\")"), "{out}");
        assert!(out.contains("(constraint clearance (min 1mm)))"), "{out}");

        let in_comment = "(version 1)\n# a lone ( here\n(rule \"b\"\n\t(constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
        let out = strip_creepage_constraints(in_comment).expect("strips despite the comment");
        assert!(!out.contains("creepage"), "{out}");
        assert!(out.contains("# a lone ( here\n"), "{out}");
        assert!(out.contains("(constraint clearance (min 1mm)))"), "{out}");
    }

    #[test]
    fn a_hash_opens_a_comment_only_at_the_start_of_a_line() {
        // KiCad's lexer (common/dsnlexer.cpp) reads `#` as a comment only as
        // a line's first non-blank character. Elsewhere it is text, and
        // skipping the rest of the line would lose the closing parentheses.
        let mid_line = "(version 1)\n(rule \"e\" #tag (constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
        let out = strip_creepage_constraints(mid_line).expect("strips despite the mid-line #");
        assert!(!out.contains("creepage"), "{out}");
        assert!(
            out.contains("(rule \"e\" #tag (constraint clearance (min 1mm))"),
            "{out}"
        );

        let indented = "(version 1)\n(rule \"f\"\n\t# a lone ( here\n\t(constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
        let out = strip_creepage_constraints(indented).expect("an indented # is still a comment");
        assert!(!out.contains("creepage"), "{out}");
        assert!(out.contains("\t# a lone ( here\n"), "{out}");
    }

    #[test]
    fn a_rule_left_with_only_non_constraint_clauses_is_dropped_whole() {
        // A rule without a constraint does nothing, whatever else it says.
        let dru = "(version 1)\n(rule \"c\" (layer outer) (constraint creepage (min 1mm)))\n(rule \"d\" (constraint clearance (min 1mm)))\n";
        let out = strip_creepage_constraints(dru).expect("creepage present");
        assert_eq!(
            out,
            "(version 1)\n\n(rule \"d\" (constraint clearance (min 1mm)))\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn view_links_the_project_and_rewrites_only_the_rules() {
        let dir = tempfile::tempdir().unwrap();
        let pcb = dir.path().join("b.kicad_pcb");
        std::fs::write(&pcb, "(kicad_pcb)").unwrap();
        std::fs::write(dir.path().join("b.kicad_pro"), "{}").unwrap();
        std::fs::write(dir.path().join("b.kicad_sch"), "(kicad_sch)").unwrap();
        std::fs::write(dir.path().join("b.kicad_dru"), DRU).unwrap();
        let (view, board) = creepage_free_view(&pcb).unwrap().expect("view");
        assert_eq!(board, view.path().join("b.kicad_pcb"));
        for name in ["b.kicad_pcb", "b.kicad_pro", "b.kicad_sch"] {
            let link = view.path().join(name);
            assert!(
                std::fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "{name}"
            );
        }
        let rules = std::fs::read_to_string(view.path().join("b.kicad_dru")).unwrap();
        assert!(!rules.contains("creepage"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.kicad_dru")).unwrap(),
            DRU
        );
        let view_path = view.path().to_path_buf();
        drop(view);
        assert!(!view_path.exists(), "the view is removed after use");
    }

    /// #312: a candidate written elsewhere, under another name, is checked
    /// by kicad-cli as the source board of the source project, with that
    /// project's rules and netclasses beside it; the project is not written.
    #[cfg(unix)]
    #[tokio::test]
    async fn candidate_is_checked_under_the_source_projects_rules() {
        const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project.path().join("b.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb source)").unwrap();
        std::fs::write(project.path().join("b.kicad_pro"), "{\"netclasses\":1}").unwrap();
        std::fs::write(project.path().join("b.kicad_dru"), RULES).unwrap();
        let candidate = elsewhere.path().join("routed.kicad_pcb");
        std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();
        let listing = |dir: &Path| {
            let mut names: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        let project_before = listing(project.path());
        // Records the board path it was given, that board's contents and the
        // project files beside it, then writes an empty report.
        let cli = test_support::write_script(
            seen.path(),
            "drc-project-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 printf '%s' \"$last\" > '{seen}/board'\n\
                 cp \"$last\" '{seen}/contents'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_pro\" '{seen}/project'\n\
                 echo 'Failed to fetch schematic netlist for parity tests' >&2\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
                seen = seen.path().display()
            ),
            "@exit /b 1\r\n",
        );
        let report = run_drc_as_project(cli.to_str().unwrap(), &candidate, &board, false)
            .await
            .unwrap();
        assert!(!report.creepage_skipped);
        // Parity reads the source project's schematic, so an unchecked
        // parity names that schematic, not one beside the candidate.
        let diagnostic = report.schematic_parity_diagnostic.expect("parity not run");
        assert!(
            diagnostic.contains(&project.path().join("b.kicad_sch").display().to_string()),
            "{diagnostic}"
        );
        let read = |name: &str| std::fs::read_to_string(seen.path().join(name)).unwrap();
        let checked = PathBuf::from(read("board"));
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
        assert_eq!(read("contents"), "(kicad_pcb candidate)");
        assert_eq!(read("rules"), RULES);
        assert_eq!(read("project"), "{\"netclasses\":1}");
        assert_eq!(listing(project.path()), project_before);
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            "(kicad_pcb source)",
            "the source board is never written"
        );
        assert_eq!(
            listing(elsewhere.path()),
            vec![std::ffi::OsString::from("routed.kicad_pcb")],
            "no report is left beside the candidate"
        );
    }

    /// `skip_creepage` on a candidate: the view's rules are the source
    /// project's without the creepage constraints, every other rule kept, and
    /// the report says so; without creepage in the project, nothing is left
    /// out and the report does not claim it. The project is never written.
    #[cfg(unix)]
    #[tokio::test]
    async fn candidate_skips_only_the_source_projects_creepage() {
        const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n(rule \"hv\"\n\t(constraint creepage (min 8mm)))\n";
        const NO_CREEPAGE: &str =
            "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project.path().join("b.kicad_pcb");
        let dru = project.path().join("b.kicad_dru");
        std::fs::write(&board, "(kicad_pcb source)").unwrap();
        std::fs::write(&dru, RULES).unwrap();
        let candidate = elsewhere.path().join("routed.kicad_pcb");
        std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();
        // Records the rules beside the board it was given, then writes an
        // empty report.
        let cli = test_support::write_script(
            seen.path(),
            "drc-creepage-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules'\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
                seen = seen.path().display()
            ),
            "@exit /b 1\r\n",
        );
        let cli = cli.to_str().unwrap();
        let rules_seen = || std::fs::read_to_string(seen.path().join("rules")).unwrap();

        let report = run_drc_as_project(cli, &candidate, &board, true)
            .await
            .unwrap();
        assert!(report.creepage_skipped);
        let checked = rules_seen();
        assert_eq!(checked, strip_creepage_constraints(RULES).unwrap());
        assert!(
            checked.contains("(constraint clearance (min 40mm))"),
            "{checked}"
        );
        assert!(!checked.contains("creepage"), "{checked}");
        assert_eq!(std::fs::read_to_string(&dru).unwrap(), RULES);

        let report = run_drc_as_project(cli, &candidate, &board, false)
            .await
            .unwrap();
        assert!(!report.creepage_skipped);
        assert_eq!(
            rules_seen(),
            RULES,
            "without skip_creepage every rule applies"
        );

        std::fs::write(&dru, NO_CREEPAGE).unwrap();
        let report = run_drc_as_project(cli, &candidate, &board, true)
            .await
            .unwrap();
        assert!(
            !report.creepage_skipped,
            "nothing was left out, so the report must not say so"
        );
        assert_eq!(rules_seen(), NO_CREEPAGE);
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            "(kicad_pcb source)",
            "the source board is never written"
        );
    }

    #[test]
    fn no_view_without_creepage() {
        let dir = tempfile::tempdir().unwrap();
        let pcb = dir.path().join("b.kicad_pcb");
        std::fs::write(&pcb, "(kicad_pcb)").unwrap();
        assert!(creepage_free_view(&pcb).unwrap().is_none());
        std::fs::write(dir.path().join("b.kicad_dru"), "(version 1)\n").unwrap();
        assert!(creepage_free_view(&pcb).unwrap().is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn drc_report_never_touches_the_project_directory() {
        let project = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project.path().join("b.kicad_pcb");
        let existing_report = board.with_extension("drc.json");
        std::fs::write(&board, "(kicad_pcb)").unwrap();
        std::fs::write(&existing_report, b"OLD-REPORT").unwrap();

        let observed = seen.path().join("observed.txt");
        let cli = test_support::write_script(
            seen.path(),
            "drc-output-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; done\n\
                 printf '%s' \"$out\" > '{observed}'\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
                observed = observed.display()
            ),
            "@exit /b 1\r\n",
        );

        let original_permissions = {
            use std::os::unix::fs::PermissionsExt;
            let original = std::fs::metadata(project.path()).unwrap().permissions();
            let mut read_only = original.clone();
            read_only.set_mode(0o555);
            std::fs::set_permissions(project.path(), read_only).unwrap();
            original
        };

        let result = run_drc(cli.to_str().unwrap(), &board, false).await;

        std::fs::set_permissions(project.path(), original_permissions).unwrap();

        assert!(result.unwrap().violations.is_empty());
        assert_eq!(std::fs::read(&existing_report).unwrap(), b"OLD-REPORT");
        let report_path = PathBuf::from(std::fs::read_to_string(observed).unwrap().trim());
        assert_ne!(report_path.parent(), Some(project.path()));
        assert!(!report_path.exists(), "temporary report should be removed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn project_view_drc_never_overwrites_existing_project_drc_json() {
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project.path().join("b.kicad_pcb");
        let dru = project.path().join("b.kicad_dru");
        let existing_report = board.with_extension("drc.json");
        std::fs::write(&board, "(kicad_pcb source)").unwrap();
        std::fs::write(
            &dru,
            "(version 1)\n(rule \"hv\"\n\t(constraint creepage (min 8mm)))\n",
        )
        .unwrap();
        std::fs::write(&existing_report, b"OLD-REPORT").unwrap();

        let candidate = elsewhere.path().join("routed.kicad_pcb");
        std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();

        let cli = test_support::write_script(
            seen.path(),
            "drc-view-probe",
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; done\n\
             printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\nexit 0\n",
            "@exit /b 1\r\n",
        );

        let report = run_drc_as_project(cli.to_str().unwrap(), &candidate, &board, false)
            .await
            .unwrap();
        assert!(report.violations.is_empty());
        assert_eq!(
            std::fs::read(&existing_report).unwrap(),
            b"OLD-REPORT",
            "run_drc_as_project must not overwrite project <board>.drc.json"
        );

        let report = run_drc_with(cli.to_str().unwrap(), &board, false, true, false)
            .await
            .unwrap();
        assert!(report.creepage_skipped);
        assert_eq!(
            std::fs::read(&existing_report).unwrap(),
            b"OLD-REPORT",
            "skip_creepage view must not overwrite project <board>.drc.json"
        );
    }
}

/// #1387: the project view built from copies where symbolic links are not
/// available, with a KiCad-saved hierarchy: the root places `bank.kicad_sch`
/// twice, and `bank.kicad_sch` places `cell.kicad_sch` twice.
#[cfg(test)]
mod copied_view_tests {
    use super::*;

    const ROOT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
    );
    const BANK: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"
    );
    const CELL: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"
    );
    const PROJECT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"
    );
    const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";

    /// The project in `dir` with the root placing its bank sheet as
    /// `sheetfile`, the bank written at `bank_at` and its cell sheet beside it;
    /// returns the board.
    fn project(dir: &Path, sheetfile: &str, bank_at: &Path) -> PathBuf {
        let board = dir.join("nested_pages.kicad_pcb");
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(&board, "(kicad_pcb source)").unwrap();
        std::fs::write(board.with_extension("kicad_pro"), PROJECT).unwrap();
        std::fs::write(board.with_extension("kicad_dru"), RULES).unwrap();
        let root = ROOT.replace(
            "(property \"Sheetfile\" \"bank.kicad_sch\"",
            &format!("(property \"Sheetfile\" \"{sheetfile}\""),
        );
        std::fs::write(board.with_extension("kicad_sch"), root).unwrap();
        std::fs::create_dir_all(bank_at.parent().unwrap()).unwrap();
        std::fs::write(bank_at, BANK).unwrap();
        std::fs::write(bank_at.with_file_name("cell.kicad_sch"), CELL).unwrap();
        board
    }

    fn candidate(dir: &Path) -> PathBuf {
        let candidate = dir.join("routed.kicad_pcb");
        std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();
        candidate
    }

    /// Copies the directory of the board it is given to `seen/view` and its
    /// arguments to `seen/args`, one a line, then writes an empty report, as
    /// KiCad does whether or not parity ran.
    #[cfg(unix)]
    fn recording_cli(seen: &Path) -> PathBuf {
        test_support::write_script(
            seen,
            "drc-copy-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 rm -rf '{seen}/view'; cp -R \"$(dirname \"$last\")\" '{seen}/view'\n\
                 printf '%s' \"$last\" > '{seen}/board'\n\
                 printf '%s\\n' \"$@\" > '{seen}/args'\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
                seen = seen.display()
            ),
            "@exit /b 1\r\n",
        )
    }

    /// The arguments `recording_cli` was last given.
    #[cfg(unix)]
    fn recorded_args(seen: &Path) -> Vec<String> {
        std::fs::read_to_string(seen.join("args"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Without parity, the copied view holds no schematic, the zones are
    /// refilled when asked, and the empty parity array KiCad writes is
    /// reported as not run, not as a checked zero (#516).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_copied_view_without_parity_holds_no_schematic_and_reports_parity_not_run() {
        let project_dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project(
            project_dir.path(),
            "sub/bank.kicad_sch",
            &project_dir.path().join("sub/bank.kicad_sch"),
        );
        let before = files(project_dir.path());
        let candidate = candidate(elsewhere.path());
        let cli = recording_cli(seen.path());

        let report = run_drc_in_copied_view(
            cli.to_str().unwrap(),
            &candidate,
            &board,
            None,
            true,
            ExcludedFindings::Omit,
            false,
        )
        .await
        .unwrap();

        assert!(report.schematic_parity.is_none());
        assert!(
            report
                .schematic_parity_diagnostic
                .as_deref()
                .is_some_and(|reason| reason.contains("not asked")),
            "{:?}",
            report.schematic_parity_diagnostic
        );
        let view = files(&seen.path().join("view"));
        assert!(
            view.keys()
                .all(|name| name.extension().is_none_or(|ext| ext != "kicad_sch")),
            "{:?}",
            view.keys().collect::<Vec<_>>()
        );
        let args = recorded_args(seen.path());
        assert!(args.iter().any(|arg| arg == "--refill-zones"), "{args:?}");
        assert!(
            !args.iter().any(|arg| arg == "--schematic-parity"),
            "{args:?}"
        );
        assert_eq!(files(project_dir.path()), before);
    }

    /// The symbolic-link view takes the same two switches.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_project_view_refills_and_leaves_parity_out_when_asked() {
        let project_dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project(
            project_dir.path(),
            "sub/bank.kicad_sch",
            &project_dir.path().join("sub/bank.kicad_sch"),
        );
        let candidate = candidate(elsewhere.path());
        let cli = recording_cli(seen.path());
        let cli = cli.to_str().unwrap();

        let report = run_drc_as_project_with(
            cli,
            &candidate,
            &board,
            false,
            true,
            ExcludedFindings::Include,
            false,
        )
        .await
        .unwrap();
        assert!(report.schematic_parity.is_none());
        let args = recorded_args(seen.path());
        assert!(args.iter().any(|arg| arg == "--refill-zones"), "{args:?}");
        assert!(args.iter().any(|arg| arg == "--severity-all"), "{args:?}");
        assert!(
            !args.iter().any(|arg| arg == "--schematic-parity"),
            "{args:?}"
        );

        run_drc_as_project(cli, &candidate, &board, false)
            .await
            .unwrap();
        let args = recorded_args(seen.path());
        assert!(!args.iter().any(|arg| arg == "--refill-zones"), "{args:?}");
        assert!(
            args.iter().any(|arg| arg == "--schematic-parity"),
            "{args:?}"
        );
    }

    /// Every file under `dir` with its bytes, by path relative to `dir`.
    #[cfg(unix)]
    fn files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut found = std::collections::BTreeMap::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(next) = pending.pop() {
            for entry in std::fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    found.insert(path.strip_prefix(dir).unwrap().to_path_buf(), bytes);
                }
            }
        }
        found
    }

    /// The candidate under the board's name, the project's files, the root
    /// and every sheet where KiCad looks for it (the cell from the bank's
    /// directory): parity runs, the rules are the project's or the given ones,
    /// and the project is not written.
    #[cfg(unix)]
    #[tokio::test]
    async fn copies_the_project_and_its_whole_hierarchy() {
        let project_dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project(
            project_dir.path(),
            "sub/bank.kicad_sch",
            &project_dir.path().join("sub/bank.kicad_sch"),
        );
        let before = files(project_dir.path());
        let candidate = candidate(elsewhere.path());
        let cli = recording_cli(seen.path());
        let cli = cli.to_str().unwrap();

        let report = run_drc_in_copied_view(
            cli,
            &candidate,
            &board,
            None,
            false,
            ExcludedFindings::Omit,
            true,
        )
        .await
        .unwrap();

        assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));
        assert_eq!(report.schematic_parity_diagnostic, None);
        let mut expected = before.clone();
        expected.insert(
            "nested_pages.kicad_pcb".into(),
            b"(kicad_pcb candidate)".to_vec(),
        );
        assert_eq!(files(&seen.path().join("view")), expected);
        let checked = PathBuf::from(std::fs::read_to_string(seen.path().join("board")).unwrap());
        assert!(!checked.parent().unwrap().exists(), "the copy is removed");
        assert_eq!(files(project_dir.path()), before);

        run_drc_in_copied_view(
            cli,
            &candidate,
            &board,
            Some("(version 1)\n"),
            false,
            ExcludedFindings::Omit,
            true,
        )
        .await
        .unwrap();
        let view = files(&seen.path().join("view"));
        assert_eq!(view[Path::new("nested_pages.kicad_dru")], b"(version 1)\n");
        assert_eq!(files(project_dir.path()), before);
    }

    /// Each sheet is copied where KiCad looks for it from the copied root, or
    /// read in place when named by an absolute path. A sheet that is missing,
    /// unreadable or outside the project leaves the schematic out: parity is
    /// not run, never a zero, and the reason is given.
    #[cfg(unix)]
    #[tokio::test]
    async fn sheets_are_copied_where_kicad_looks_or_parity_is_not_run() {
        let outer = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let project_dir = outer.path().join("project");
        let outside = outer.path().join("bank.kicad_sch");
        let inside = project_dir.join("bank.kicad_sch");
        let in_sub = project_dir.join("sub/bank.kicad_sch");
        let candidate = candidate(elsewhere.path());
        let cli = recording_cli(seen.path());
        let in_sub_display = in_sub.display().to_string();
        let always = [
            "nested_pages.kicad_pcb",
            "nested_pages.kicad_pro",
            "nested_pages.kicad_dru",
            "nested_pages.kicad_sch",
        ];
        for (sheetfile, bank_at, bank, copies, reason) in [
            (
                "sub/../bank.kicad_sch",
                &inside,
                BANK,
                &["bank.kicad_sch", "cell.kicad_sch"][..],
                None,
            ),
            (outside.to_str().unwrap(), &outside, BANK, &[][..], None),
            (
                "sub/bank.kicad_sch",
                &outside,
                BANK,
                &[][..],
                Some("does not exist"),
            ),
            (
                "../bank.kicad_sch",
                &outside,
                BANK,
                &[][..],
                Some("is outside the project directory"),
            ),
            (
                "sub/bank.kicad_sch",
                &in_sub,
                "(kicad_sch",
                &[][..],
                Some(in_sub_display.as_str()),
            ),
            (
                "sub/bank.kicad_sch",
                &in_sub,
                "(kicad_pcb source)",
                &[][..],
                Some("is not a KiCad schematic"),
            ),
        ] {
            let _ = std::fs::remove_dir_all(&project_dir);
            let _ = std::fs::remove_file(&outside);
            let board = project(&project_dir, sheetfile, bank_at);
            std::fs::write(bank_at, bank).unwrap();
            // A `..` step is resolved on disk, as from a sheet that lives in it.
            std::fs::create_dir_all(project_dir.join("sub")).unwrap();

            let report = run_drc_in_copied_view(
                cli.to_str().unwrap(),
                &candidate,
                &board,
                None,
                false,
                ExcludedFindings::Omit,
                true,
            )
            .await
            .unwrap();

            let diagnostic = report.schematic_parity_diagnostic.unwrap_or_default();
            let names: Vec<PathBuf> = files(&seen.path().join("view")).into_keys().collect();
            match reason {
                None => {
                    let parity = report.schematic_parity.as_ref().map(Vec::len);
                    assert_eq!(parity, Some(0), "{sheetfile}: {diagnostic}");
                    let mut expected: Vec<PathBuf> =
                        always.iter().chain(copies).map(PathBuf::from).collect();
                    expected.sort();
                    assert_eq!(names, expected, "{sheetfile}");
                }
                Some(reason) => {
                    assert!(report.schematic_parity.is_none(), "{sheetfile}");
                    assert!(
                        diagnostic.contains("could not be copied") && diagnostic.contains(reason),
                        "{sheetfile}: {diagnostic}"
                    );
                    assert!(
                        !names.contains(&PathBuf::from("nested_pages.kicad_sch")),
                        "{sheetfile}: the root is left out"
                    );
                }
            }
        }
    }

    /// Without a root schematic or project files, the candidate is still
    /// checked. A root saved during the DRC was absent from the checked view.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_board_without_a_schematic_reports_the_missing_root() {
        let project_dir = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project_dir.path().join("b.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb source)").unwrap();
        let candidate = candidate(seen.path());
        let record = recording_cli(seen.path());
        let root = board.with_extension("kicad_sch");
        let cli = test_support::write_script(
            seen.path(),
            "drc-with-late-root",
            &format!(
                "#!/bin/sh\ncp '{fixture}' '{root}' || exit 4\nexec '{record}' \"$@\"\n",
                fixture = concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
                ),
                root = root.display(),
                record = record.display(),
            ),
            "@exit /b 1\r\n",
        );

        let report = run_drc_in_copied_view(
            cli.to_str().unwrap(),
            &candidate,
            &board,
            None,
            false,
            ExcludedFindings::Omit,
            true,
        )
        .await
        .unwrap();

        assert!(root.is_file());
        assert!(report.schematic_parity.is_none());
        let diagnostic = report.schematic_parity_diagnostic.unwrap();
        assert!(
            diagnostic.contains(&root.display().to_string())
                && diagnostic.contains("does not exist"),
            "{diagnostic}"
        );
        let view: Vec<PathBuf> = files(&seen.path().join("view")).into_keys().collect();
        assert_eq!(view, vec![PathBuf::from("b.kicad_pcb")]);
    }

    /// The copy is removed when kicad-cli fails too.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_copy_is_removed_when_kicad_cli_fails() {
        let project_dir = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project(
            project_dir.path(),
            "bank.kicad_sch",
            &project_dir.path().join("bank.kicad_sch"),
        );
        let candidate = candidate(seen.path());
        let cli = test_support::write_script(
            seen.path(),
            "drc-fails",
            &format!(
                "#!/bin/sh\nfor a; do last=\"$a\"; done\nprintf '%s' \"$last\" > '{seen}/board'\nexit 3\n",
                seen = seen.path().display()
            ),
            "@exit /b 1\r\n",
        );

        let error = run_drc_in_copied_view(
            cli.to_str().unwrap(),
            &candidate,
            &board,
            None,
            false,
            ExcludedFindings::Omit,
            true,
        )
        .await
        .unwrap_err();

        assert!(format!("{error:#}").contains("exited with 3"), "{error:#}");
        let checked = PathBuf::from(std::fs::read_to_string(seen.path().join("board")).unwrap());
        assert!(
            checked.ends_with("nested_pages.kicad_pcb"),
            "{}",
            checked.display()
        );
        assert!(!checked.parent().unwrap().exists(), "the copy is removed");
    }

    /// On every platform, a candidate elsewhere under another name is checked
    /// under the board's name with the project's files and its whole
    /// hierarchy, sheets in a subdirectory included. Before #1387, Windows
    /// checked it alone.
    #[tokio::test]
    async fn a_candidate_is_checked_with_the_projects_rules_and_hierarchy() {
        let project_dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project(
            project_dir.path(),
            "sub/bank.kicad_sch",
            &project_dir.path().join("sub/bank.kicad_sch"),
        );
        // `apply_specctra_ses` passes the canonical board path, which is a
        // verbatim `\\?\` path on Windows.
        let board = board.canonicalize().unwrap();
        let candidate = candidate(elsewhere.path());
        // Records the board, project and rules files named like the board it
        // is given, and reports a parity finding unless the root and both
        // sheets are where KiCad looks for them.
        let finding = r#"[{"type":"missing_footprint","description":"sheet not loaded","severity":"warning","items":[]}]"#;
        let cli = test_support::write_script(
            seen.path(),
            "drc-hierarchy-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 dir=$(dirname \"$last\"); stem=\"${{last%.kicad_pcb}}\"\n\
                 cp \"$last\" '{seen}/board'; cp \"$stem.kicad_pro\" '{seen}/project'; cp \"$stem.kicad_dru\" '{seen}/rules'\n\
                 parity='{finding}'\n\
                 [ -f \"$stem.kicad_sch\" ] && [ -f \"$dir/sub/bank.kicad_sch\" ] && [ -f \"$dir/sub/cell.kicad_sch\" ] && parity='[]'\n\
                 printf '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":%s}}' \"$parity\" > \"$out\"\nexit 0\n",
                seen = seen.path().display()
            ),
            &format!(
                "@echo off\r\n:loop\r\nif \"%~1\"==\"\" goto run\r\nif \"%~1\"==\"--output\" set \"out=%~2\"\r\n\
                 set \"board=%~1\"\r\nshift\r\ngoto loop\r\n:run\r\n\
                 for %%F in (\"%board%\") do set \"dir=%%~dpF\"\r\n\
                 for %%F in (\"%board%\") do set \"stem=%%~dpnF\"\r\n\
                 copy /Y \"%board%\" \"{seen}\\board\" >nul || exit /b 4\r\n\
                 copy /Y \"%stem%.kicad_pro\" \"{seen}\\project\" >nul || exit /b 4\r\n\
                 copy /Y \"%stem%.kicad_dru\" \"{seen}\\rules\" >nul || exit /b 4\r\n\
                 if not exist \"%stem%.kicad_sch\" goto unchecked\r\n\
                 if not exist \"%dir%sub\\bank.kicad_sch\" goto unchecked\r\n\
                 if not exist \"%dir%sub\\cell.kicad_sch\" goto unchecked\r\n\
                 echo {{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}> \"%out%\"\r\nexit /b 0\r\n\
                 :unchecked\r\n\
                 echo {{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":{finding}}}> \"%out%\"\r\nexit /b 0\r\n",
                seen = seen.path().display()
            ),
        );

        let report = run_drc_as_project(cli.to_str().unwrap(), &candidate, &board, false)
            .await
            .unwrap();

        assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));
        assert_eq!(report.schematic_parity_diagnostic, None);
        let read = |name: &str| std::fs::read_to_string(seen.path().join(name)).unwrap();
        assert_eq!(read("board"), "(kicad_pcb candidate)");
        assert_eq!(read("project"), PROJECT);
        assert_eq!(read("rules"), RULES);
    }
}
