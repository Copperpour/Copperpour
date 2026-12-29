//! `list_drc_exclusions`: the DRC exclusions a project stores, and the
//! findings KiCad still excludes by them (#33).
//!
//! KiCad 10 keeps them in the project file under
//! `board.design_settings.drc_exclusions`, each a `[key, comment]` pair or,
//! as an older KiCad wrote it, a bare key (`pcbnew/board_design_settings.cpp`).
//! The key is `PCB_MARKER::SerializeToString()` (`pcbnew/pcb_marker.cpp`): the
//! check, the marker's position and its items' ids, laid out per check. No IPC
//! message reads or writes them, and no kicad-cli output names a key or a
//! marker position, so keys are read as stored and never built here.
//!
//! `BOARD::ResolveDRCExclusions` (`pcbnew/board.cpp`) excludes a marker whose
//! key is stored exactly, which names the marker's items, except an
//! `unconnected_items` marker: any key that agrees on the check and position
//! excludes it, and each such key excludes one marker. kicad-cli
//! `--severity-exclusions` lists the excluded findings with their comments,
//! but not which key excluded each, and a custom rule of severity `exclusion`
//! excludes findings with no key at all. A key therefore matches a current
//! finding `false` when no excluded finding can be it; `true` when there are as
//! many excluded `unconnected_items` findings as such keys, or, with no such
//! custom rule, when it is the only key an excluded finding can be; and `null`
//! otherwise. A check this DRC does not run, or stops recording at KiCad's
//! per-check limit, excludes nothing, as in KiCad's own run.
//!
//! KiCad 11 stores `{"marker": ..., "comment": ...}` objects instead, the
//! ProtoJSON of `kiapi.board.DrcExclusion` (`pcbnew/drc/drc_exclusion.cpp`),
//! and converts older entries when it loads. It matches them on the whole
//! marker, `unconnected_items` included (apart from the layer), so each names
//! the items of the finding it excludes. On a board that KiCad 11 saved, KiCad
//! 10's keys are therefore matched on their items as well. `drc_exclusion_edit`
//! adds and removes exclusions there.

use super::drc_severity::{LINE_WIDTH, file_key};
use super::{ToolContext, ToolDef, board_source, drc, get_path};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::cli::{DrcReport, DrcViolation};
use anyhow::Context;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const UNCONNECTED: &str = "unconnected_items";

/// KiCad 10's board format. KiCad 10 opens no newer one (10.0.6,
/// `PCB_IO_KICAD_SEXPR_PARSER::parseBOARD_unchecked`).
const KICAD_10_BOARD: u64 = 20260206;

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "list_drc_exclusions",
        "List the DRC exclusions stored in the board's project file, each with its comment, \
         and the findings a fresh kicad-cli DRC of the saved board reports as excluded. Each \
         exclusion's `matches_current_finding` is false when this DRC excluded no finding it \
         can be: the finding is gone, its check did not run (an ignored check, listed in \
         `ignored_checks`, or schematic parity without a schematic), or KiCad stopped \
         recording that check at its per-check limit first; true when that is provable, and null when KiCad's report \
         cannot tell which exclusion or custom rule excluded a finding; `finding_indexes` \
         lists the excluded findings it can be. Refuses a project or custom rules file that changes \
         while DRC runs. It does not change exclusions: add_drc_exclusion and \
         remove_drc_exclusion do for a board saved by KiCad 11; KiCad 10 has no supported API \
         for it, so there use KiCad's DRC dialog. Reads the saved files, so exclusions \
         KiCad has not saved yet are not seen.",
        json!({
            "type": "object",
            "properties": {
                "board": {
                    "type": "string",
                    "description": "Path to .kicad_pcb file; the exclusions are read from the .kicad_pro beside it"
                }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_list_drc_exclusions(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::CliSaved)
}

/// KiCad 11's `kiapi.board.DrcErrorType` names and the checks they are, from
/// 11.0.0-rc1's `pcbnew/api/api_pcb_enums.cpp` and `pcbnew/drc/drc_item.cpp`.
pub(super) const KICAD_11_CHECKS: &[(&str, &str)] = &[
    ("DRCET_ALLOWED_ITEMS", "items_not_allowed"),
    ("DRCET_ANNULAR_WIDTH", "annular_width"),
    ("DRCET_ASSERTION_FAILURE", "assertion_failure"),
    ("DRCET_CLEARANCE", "clearance"),
    ("DRCET_CONNECTION_WIDTH", "connection_width"),
    ("DRCET_COPPER_OUTSIDE_BOARD", "copper_outside_board"),
    ("DRCET_COPPER_SLIVER", "copper_sliver"),
    ("DRCET_CREEPAGE", "creepage"),
    ("DRCET_DANGLING_TRACK", "track_dangling"),
    ("DRCET_DANGLING_VIA", "via_dangling"),
    (
        "DRCET_DIFF_PAIR_GAP_OUT_OF_RANGE",
        "diff_pair_gap_out_of_range",
    ),
    (
        "DRCET_DIFF_PAIR_UNCOUPLED_LENGTH_TOO_LONG",
        "diff_pair_uncoupled_length_too_long",
    ),
    ("DRCET_DISABLED_LAYER_ITEM", "item_on_disabled_layer"),
    ("DRCET_DRILLED_HOLES_COLOCATED", "holes_co_located"),
    ("DRCET_DRILLED_HOLES_TOO_CLOSE", "hole_to_hole"),
    ("DRCET_DRILL_OUT_OF_RANGE", "drill_out_of_range"),
    ("DRCET_DUPLICATE_FOOTPRINT", "duplicate_footprints"),
    ("DRCET_EDGE_CLEARANCE", "copper_edge_clearance"),
    ("DRCET_EXTRA_FOOTPRINT", "extra_footprint"),
    ("DRCET_FOOTPRINT", "footprint"),
    ("DRCET_FOOTPRINT_FILTERS", "footprint_filters_mismatch"),
    (
        "DRCET_FOOTPRINT_SCALED_WITH_PADS",
        "footprint_scaled_with_pads",
    ),
    ("DRCET_FOOTPRINT_TYPE_MISMATCH", "footprint_type_mismatch"),
    ("DRCET_GENERIC_ERROR", "generic_error"),
    ("DRCET_GENERIC_WARNING", "generic_warning"),
    ("DRCET_HOLE_ASPECT_RATIO", "hole_aspect_ratio"),
    ("DRCET_HOLE_CLEARANCE", "hole_clearance"),
    ("DRCET_INVALID_OUTLINE", "invalid_outline"),
    ("DRCET_ISOLATED_COPPER", "isolated_copper"),
    ("DRCET_LENGTH_OUT_OF_RANGE", "length_out_of_range"),
    ("DRCET_LIB_FOOTPRINT_ISSUES", "lib_footprint_issues"),
    ("DRCET_LIB_FOOTPRINT_MISMATCH", "lib_footprint_mismatch"),
    ("DRCET_LINE_WIDTH", "line_width"),
    ("DRCET_MALFORMED_COURTYARD", "malformed_courtyard"),
    (
        "DRCET_MALFORMED_MICROVIA_STACK_SPAN",
        "malformed_microvia_stack_span",
    ),
    ("DRCET_MICROVIA_CROSSES_CORE", "microvia_crosses_core"),
    (
        "DRCET_MICROVIA_DRILL_OUT_OF_RANGE",
        "microvia_drill_out_of_range",
    ),
    (
        "DRCET_MICROVIA_SPANS_DIELECTRICS",
        "microvia_spans_dielectrics",
    ),
    ("DRCET_MICROVIA_STACK_DEPTH", "microvia_stack_depth"),
    (
        "DRCET_MICROVIA_STACK_NOT_FILLED",
        "microvia_stack_not_filled",
    ),
    (
        "DRCET_MIRRORED_TEXT_ON_FRONT_LAYER",
        "mirrored_text_on_front_layer",
    ),
    ("DRCET_MISSING_COURTYARD", "missing_courtyard"),
    ("DRCET_MISSING_FOOTPRINT", "missing_footprint"),
    ("DRCET_MISSING_TUNING_PROFILE", "missing_tuning_profile"),
    ("DRCET_NET_CHAIN_RETURN_PATH_BREAK", "net_chain_return_path"),
    ("DRCET_NET_CHAIN_STUB_TOO_LONG", "net_chain_stub_length"),
    (
        "DRCET_NET_CHAIN_TUNING_PROFILES",
        "net_chain_tuning_profiles",
    ),
    ("DRCET_NET_CONFLICT", "net_conflict"),
    (
        "DRCET_NONMIRRORED_TEXT_ON_BACK_LAYER",
        "nonmirrored_text_on_back_layer",
    ),
    ("DRCET_NPTH_IN_COURTYARD", "npth_inside_courtyard"),
    ("DRCET_OVERLAPPING_FOOTPRINTS", "courtyards_overlap"),
    ("DRCET_PADSTACK", "padstack"),
    ("DRCET_PADSTACK_INVALID", "padstack_invalid"),
    ("DRCET_PAD_TH_WITH_NO_HOLE", "through_hole_pad_without_hole"),
    ("DRCET_PTH_IN_COURTYARD", "pth_inside_courtyard"),
    (
        "DRCET_SCHEMATIC_FIELDS_PARITY",
        "footprint_symbol_field_mismatch",
    ),
    ("DRCET_SCHEMATIC_PARITY", "footprint_symbol_mismatch"),
    ("DRCET_SHORTING_ITEMS", "shorting_items"),
    ("DRCET_SILK_CLEARANCE", "silk_overlap"),
    ("DRCET_SILK_EDGE_CLEARANCE", "silk_edge_clearance"),
    ("DRCET_SILK_MASK_CLEARANCE", "silk_over_copper"),
    ("DRCET_SKEW_OUT_OF_RANGE", "skew_out_of_range"),
    ("DRCET_SOLDERMASK_BRIDGE", "solder_mask_bridge"),
    ("DRCET_STARVED_THERMAL", "starved_thermal"),
    ("DRCET_TEXT_HEIGHT", "text_height"),
    ("DRCET_TEXT_ON_EDGECUTS", "text_on_edge_cuts"),
    ("DRCET_TRACKS_CROSSING", "tracks_crossing"),
    ("DRCET_TRACK_ANGLE", "track_angle"),
    (
        "DRCET_TRACK_NOT_CENTERED_ON_VIA",
        "track_not_centered_on_via",
    ),
    (
        "DRCET_TRACK_ON_POST_MACHINED_LAYER",
        "track_on_post_machined_layer",
    ),
    ("DRCET_TRACK_SEGMENT_LENGTH", "track_segment_length"),
    ("DRCET_TRACK_WIDTH", "track_width"),
    (
        "DRCET_TUNING_PROFILE_IMPLICIT_RULES",
        "tuning_profile_track_geometries",
    ),
    ("DRCET_UNCONNECTED_ITEMS", "unconnected_items"),
    ("DRCET_UNRESOLVED_VARIABLE", "unresolved_variable"),
    ("DRCET_VIA_COUNT_OUT_OF_RANGE", "too_many_vias"),
    ("DRCET_VIA_DIAMETER", "via_diameter"),
];

/// The key of the check that KiCad 11's API calls `name`.
pub(super) fn kicad_11_check(name: &str) -> Option<&'static str> {
    KICAD_11_CHECKS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, check)| *check)
}

pub(super) struct Exclusion {
    /// As the project stores it: KiCad 10's key or KiCad 11's marker.
    pub(super) stored: Value,
    pub(super) comment: Option<String>,
    /// `None` when the marker does not name a check in `KICAD_11_CHECKS`.
    check: Option<String>,
    items: Vec<String>,
    /// KiCad 10 matches an `unconnected_items` key without its items.
    any_items: bool,
}

impl Exclusion {
    fn from_key(key: &str, comment: Option<String>, kicad_11_board: bool) -> Self {
        let check = key.split('|').next().unwrap_or_default();
        Self {
            stored: json!(key),
            comment,
            check: Some(check.to_owned()),
            items: key.split('|').skip(1).map(str::to_owned).collect(),
            any_items: !kicad_11_board && check == UNCONNECTED,
        }
    }

    /// ProtoJSON leaves out an empty comment, an empty item list and an unknown
    /// error type, which 11.0.0-rc1 gives a `via_stitch_overlap` marker.
    fn from_proto_json(entry: &Value) -> Option<Self> {
        let marker = entry.get("marker")?;
        let error_type = marker.as_object()?.get("error_type");
        let items = match marker.get("items") {
            Some(items) => items
                .as_array()?
                .iter()
                .map(|item| Some(item.get("value")?.as_str()?.to_owned()))
                .collect::<Option<_>>()?,
            None => Vec::new(),
        };
        let comment = match entry.get("comment") {
            Some(comment) => comment.as_str()?,
            None => "",
        };
        Some(Self {
            stored: marker.clone(),
            comment: Some(comment.to_owned()),
            check: error_type
                .and_then(|name| kicad_11_check(name.as_str()?))
                .map(str::to_owned),
            items,
            any_items: false,
        })
    }

    /// Whether KiCad could have excluded `finding` by this exclusion.
    pub(super) fn can_be(&self, finding: &DrcViolation) -> bool {
        self.check
            .as_ref()
            .is_none_or(|check| file_key(check, finding.rule == LINE_WIDTH) == finding.rule)
            && (self.any_items
                || finding.items.iter().all(|item| {
                    item.uuid
                        .as_ref()
                        .is_some_and(|uuid| self.items.contains(uuid))
                }))
    }
}

fn stored_exclusions(project: &Value, kicad_11_board: bool) -> anyhow::Result<Vec<Exclusion>> {
    let Some(entries) = project.pointer("/board/design_settings/drc_exclusions") else {
        return Ok(Vec::new());
    };
    let entries = entries
        .as_array()
        .context("board.design_settings.drc_exclusions is not an array")?;
    entries
        .iter()
        .map(|entry| match entry {
            Value::String(key) => Ok(Exclusion::from_key(key, None, kicad_11_board)),
            Value::Array(pair) => match pair.as_slice() {
                [Value::String(key), Value::String(comment)] => {
                    let comment = Some(comment.clone());
                    Ok(Exclusion::from_key(key, comment, kicad_11_board))
                }
                _ => anyhow::bail!("unrecognized DRC exclusion {entry}"),
            },
            _ => Exclusion::from_proto_json(entry)
                .with_context(|| format!("unrecognized DRC exclusion {entry}")),
        })
        .collect()
}

/// Each exclusion's `matches_current_finding` and the indices of the findings
/// it can be, as the module documentation reads them.
fn match_exclusions(
    exclusions: &[Exclusion],
    findings: &[&DrcViolation],
    rules_exclude: bool,
) -> Vec<(Option<bool>, Vec<usize>)> {
    let explaining: Vec<Vec<usize>> = findings
        .iter()
        .map(|finding| {
            (0..exclusions.len())
                .filter(|&index| exclusions[index].can_be(finding))
                .collect()
        })
        .collect();
    let unconnected_keys = exclusions
        .iter()
        .filter(|exclusion| exclusion.any_items)
        .count();
    exclusions
        .iter()
        .enumerate()
        .map(|(index, exclusion)| {
            let found: Vec<usize> = (0..findings.len())
                .filter(|&finding| explaining[finding].contains(&index))
                .collect();
            let matches = if found.is_empty() {
                Some(false)
            } else if exclusion.any_items {
                (found.len() == unconnected_keys).then_some(true)
            } else {
                (!rules_exclude && found.iter().any(|&finding| explaining[finding] == [index]))
                    .then_some(true)
            };
            (matches, found)
        })
        .collect()
}

pub(super) async fn read_if_present(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    match tokio::fs::read(path).await {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

/// The project file beside a board.
pub(super) struct Project {
    pub(super) path: PathBuf,
    pub(super) text: String,
    pub(super) json: Value,
    pub(super) exclusions: Vec<Exclusion>,
    /// Whether KiCad 11 saved the board, so that KiCad 10 cannot open it.
    pub(super) kicad_11_board: bool,
}

async fn saved_by_kicad_11(board: &Path) -> bool {
    let text = tokio::fs::read_to_string(board).await.unwrap_or_default();
    copperpour_sexp::parse_sexp(&text)
        .ok()
        .and_then(|tree| tree.find_str("version")?.parse::<u64>().ok())
        .is_some_and(|version| version > KICAD_10_BOARD)
}

pub(super) async fn read_project(board: &Path) -> anyhow::Result<Result<Project, CallToolResult>> {
    let path = board.with_extension("kicad_pro");
    let Some(text) = read_if_present(&path).await? else {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&path),
            format!(
                "No project file at {}. KiCad stores DRC exclusions in the .kicad_pro \
                 beside the board. No DRC was run.",
                path.display()
            ),
        )));
    };
    let kicad_11_board = saved_by_kicad_11(board).await;
    let read = || -> anyhow::Result<_> {
        let text = String::from_utf8(text)?;
        let json = serde_json::from_str(&text)?;
        let exclusions = stored_exclusions(&json, kicad_11_board)?;
        Ok((text, json, exclusions))
    };
    Ok(match read() {
        Ok((text, json, exclusions)) => Ok(Project {
            path,
            text,
            json,
            exclusions,
            kicad_11_board,
        }),
        Err(error) => Err(CallToolResult::error_kind(
            ToolErrorKind::MalformedFile {
                path: path.display().to_string(),
                reason: format!("{error:#}"),
            },
            format!(
                "Cannot read DRC exclusions from {}: {error:#}. No DRC was run.",
                path.display()
            ),
        )),
    })
}

/// A project and the findings that a fresh kicad-cli DRC excludes with it.
pub(super) struct Observed {
    pub(super) project: Project,
    /// Whether a custom rule can exclude a finding too.
    pub(super) rules_exclude: bool,
    pub(super) report: DrcReport,
    evidence: drc::DrcSourceEvidence,
    snapshot: Vec<u8>,
}

impl Observed {
    pub(super) fn provenance(
        &self,
        body: &mut Value,
        ctx: &ToolContext<impl crate::tools::ContextFlavor>,
        board: &Path,
    ) {
        let parity_checked = self.report.schematic_parity.is_some();
        self.evidence
            .provenance(body, ctx, board, &self.snapshot, parity_checked);
        body["sources"]["exclusions"] = json!(board_source::FROM_PROJECT_FILE);
    }
}

pub(super) async fn observe(
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board: &Path,
) -> anyhow::Result<Result<Observed, CallToolResult>> {
    let rules_path = board.with_extension("kicad_dru");
    let project = match read_project(board).await? {
        Ok(project) => project,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let rules = read_if_present(&rules_path).await?;
    // A custom rule of severity `exclusion` excludes findings without a stored
    // key (`MARKER_BASE::IsTreatedAsExcluded`, `include/marker_base.h`).
    let rules_exclude = rules.as_deref().is_some_and(|rules| {
        let rules = String::from_utf8_lossy(rules);
        let tokens: Vec<&str> = rules
            .split(|c: char| !c.is_alphanumeric())
            .filter(|token| !token.is_empty())
            .collect();
        tokens
            .windows(2)
            .any(|pair| pair == ["severity", "exclusion"])
    });

    let (report, evidence, snapshot) = match drc::run_check(ctx, board, &json!({}), true).await? {
        Ok(check) => check,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if read_if_present(&project.path).await?.as_deref() != Some(project.text.as_bytes())
        || read_if_present(&rules_path).await? != rules
    {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![
                    project.path.display().to_string(),
                    rules_path.display().to_string(),
                ],
            },
            "The project or custom rules file changed while DRC ran. No result was accepted. \
             Retry when they are stable.",
        )));
    }
    Ok(Ok(Observed {
        project,
        rules_exclude,
        report,
        evidence,
        snapshot,
    }))
}

/// An excluded finding with the comment of its exclusion.
pub(super) fn excluded_finding_json(finding: &DrcViolation) -> Value {
    let mut json = drc::drc_finding_json(finding);
    json["comment"] = json!(finding.exclusion_comment);
    json
}

async fn handle_list_drc_exclusions(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let observed = match observe(ctx, &board).await? {
        Ok(observed) => observed,
        Err(refusal) => return Ok(refusal),
    };
    let exclusions = &observed.project.exclusions;
    let findings: Vec<&DrcViolation> = observed.report.all().collect();
    let matches = match_exclusions(exclusions, &findings, observed.rules_exclude);
    let mut body = json!({
        "board": board,
        "project": observed.project.path,
        "count": exclusions.len(),
        "exclusions": exclusions.iter().zip(matches).map(|(exclusion, (matches, found))| json!({
            "exclusion": exclusion.stored,
            "comment": exclusion.comment,
            "matches_current_finding": matches,
            "finding_indexes": found,
        })).collect::<Vec<_>>(),
        "excluded_findings": findings.iter().copied().map(excluded_finding_json).collect::<Vec<_>>(),
        "ignored_checks": drc::ignored_check_keys(&observed.report),
    });
    observed.provenance(&mut body, ctx, &board);
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
mod tests {
    //! The project files of KiCad 10.0.8's QA projects `issue17429` and
    //! `issue14008` (`qa/data/pcbnew`), each with the report kicad-cli wrote for
    //! its board with `--severity-exclusions`: `drc_exclusions_kicad10.README.md`.
    //! The fake kicad-cli returns those reports, so the board checked here is a
    //! stand-in.
    use crate::tools::ServerConfig;
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};

    use copperpour_tool_api::test_support::fixture_path as fixture;

    fn report(project: &str) -> Value {
        let path = fixture(format!("drc_exclusions_{project}.drc.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// A stand-in board beside the fixture project's file, as `board.kicad_pcb`
    /// and `board.kicad_pro` in `dir`.
    fn board(dir: &Path, project: &str) -> PathBuf {
        let board = dir.join("board.kicad_pcb");
        std::fs::copy(fixture("specctra_two_resistors.kicad_pcb"), &board).unwrap();
        std::fs::copy(
            fixture(format!("drc_exclusions_{project}.kicad_pro")),
            board.with_extension("kicad_pro"),
        )
        .unwrap();
        board
    }

    /// A kicad-cli that writes `report` to its `--output` path, `$4` in
    /// `drc_args`, when asked for `--severity-exclusions`, and otherwise a
    /// report without the excluded findings, as kicad-cli leaves them out. It
    /// then runs `also`, a shell and a `cmd.exe` line.
    fn fake_kicad_cli(dir: &Path, report: &Value, also: [&str; 2]) -> PathBuf {
        let path = dir.join("excluded.drc.json");
        std::fs::write(&path, report.to_string()).unwrap();
        let empty = r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#;
        crate::tools::cli::test_support::write_script(
            dir,
            "kicad-cli",
            &format!(
                "#!/bin/sh\ncase \" $* \" in *' --severity-exclusions '*) cp '{}' \"$4\" ;; \
                 *) printf '%s' '{empty}' > \"$4\" ;; esac\n{}\n",
                path.display(),
                also[0]
            ),
            &format!(
                "@echo off\r\necho %* | findstr /c:\"--severity-exclusions\" >nul\r\n\
                 if errorlevel 1 (> \"%~4\" echo {empty}) else (copy /y \"{}\" \"%~4\" >nul)\r\n\
                 {}\r\n",
                path.display(),
                also[1]
            ),
        )
    }

    async fn handler(kicad_cli: &Path) -> crate::mcp::handler::McpHandler {
        crate::test_handler(ServerConfig {
            eager_toolsets: true,
            kicad_cli: kicad_cli.display().to_string(),
            ..Default::default()
        })
        .await
        .unwrap()
    }

    async fn call(kicad_cli: &Path, board: &Path) -> Value {
        served(&handler(kicad_cli).await, board).await
    }

    async fn served(handler: &crate::mcp::handler::McpHandler, board: &Path) -> Value {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "list_drc_exclusions", "arguments": {"board": board}}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let mut body: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        body["is_error"] = response["isError"].clone();
        body
    }

    fn matches(body: &Value) -> Vec<Value> {
        body["exclusions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|exclusion| exclusion["matches_current_finding"].clone())
            .collect()
    }

    fn finding_indexes(body: &Value) -> Value {
        body["exclusions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|exclusion| exclusion["finding_indexes"].clone())
            .collect()
    }

    /// Changes the marker of the stored exclusion `index` beside `board`.
    fn edit_marker(board: &Path, index: usize, edit: impl FnOnce(&mut Value)) {
        let path = board.with_extension("kicad_pro");
        let mut project: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        edit(&mut project["board"]["design_settings"]["drc_exclusions"][index]["marker"]);
        std::fs::write(&path, project.to_string()).unwrap();
    }

    /// The three `annular_width` keys name their vias, so each excluded via
    /// has one key; the seven `unconnected_items` keys are matched on
    /// position, and their item ids differ from the findings' (key 3 names
    /// `40bfd180…` where finding 7 names `a9d1c759…`), but there are as many
    /// excluded unconnected findings as keys.
    #[tokio::test]
    async fn each_stored_exclusion_is_matched_to_the_findings_kicad_excludes() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "issue17429");
        // A word in a comment and a rule of another severity exclude nothing.
        std::fs::write(
            board.with_extension("kicad_dru"),
            "(version 1)\n# no exclusion here\n\
             (rule \"a\" (constraint clearance (min 0.1mm)) (severity error))\n",
        )
        .unwrap();
        let cli = fake_kicad_cli(dir.path(), &report("issue17429"), ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(body["count"], 10);
        assert_eq!(
            body["exclusions"][0],
            json!({
                "exclusion": "annular_width|113596405|160181800|\
                              1503dbdb-28b2-4a5a-8b2d-94a0f105210d|\
                              00000000-0000-0000-0000-000000000000",
                "comment": "",
                "matches_current_finding": true,
                "finding_indexes": [1],
            })
        );
        assert_eq!(body["exclusions"][1]["finding_indexes"], json!([0]));
        assert_eq!(body["exclusions"][2]["finding_indexes"], json!([2]));
        assert_eq!(
            body["exclusions"][3]["exclusion"],
            "unconnected_items|115460000|156600000|40bfd180-8d01-4068-ab6f-6594ed83a43d|\
             3849f54e-dedf-435c-94cc-89af7c496ef6"
        );
        for key in 3..10 {
            assert_eq!(
                body["exclusions"][key]["finding_indexes"],
                json!([3, 4, 5, 6, 7, 8, 9])
            );
        }
        assert_eq!(matches(&body), vec![json!(true); 10]);
        let findings = body["excluded_findings"].as_array().unwrap();
        assert_eq!(findings.len(), 10);
        assert_eq!(findings[1]["rule"], "annular_width");
        assert_eq!(
            findings[1]["items"][0]["uuid"],
            "1503dbdb-28b2-4a5a-8b2d-94a0f105210d"
        );
        assert!(findings.iter().all(|finding| finding["comment"] == ""));
        assert_eq!(body["sources"]["exclusions"], "project_file");
        assert_eq!(body["sources"]["drc"], "kicad_cli");
    }

    /// Four exclusions as KiCad 11 saves them, with the findings they exclude:
    /// `drc_exclusions_kicad11.README.md`. Unlike KiCad 10's keys, each
    /// `unconnected_items` exclusion names its finding's items.
    #[tokio::test]
    async fn exclusions_saved_by_kicad_11_are_matched_on_their_items() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "kicad11");
        let cli = fake_kicad_cli(dir.path(), &report("kicad11"), ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(matches(&body), vec![json!(true); 4]);
        assert_eq!(finding_indexes(&body), json!([[2], [3], [1], [0]]));
        assert_eq!(body["exclusions"][0]["comment"], "");
        assert_eq!(
            body["exclusions"][3],
            json!({
                "exclusion": {
                    "error_type": "DRCET_SOLDERMASK_BRIDGE",
                    "items": [
                        {"value": "0e2937a2-3a1d-4500-820f-66413c730b12"},
                        {"value": "b3a96f29-7750-4145-a994-dc4d3e682de0"}
                    ],
                    "marker_type": "MT_DRC",
                    "position": {"x_nm": "115810000", "y_nm": "157800000"}
                },
                "comment": "reviewed and accepted",
                "matches_current_finding": true,
                "finding_indexes": [0],
            })
        );
        assert_eq!(body["excluded_findings"][0]["rule"], "solder_mask_bridge");
        assert_eq!(
            body["excluded_findings"][0]["comment"],
            "reviewed and accepted"
        );
    }

    /// KiCad 10's keys beside a board KiCad 11 saved, against the four findings
    /// of a KiCad 11 report. Each `unconnected_items` key is matched on its
    /// items too, so only two of the seven can be one of them.
    #[tokio::test]
    async fn the_keys_of_kicad_10_are_matched_on_their_items_by_kicad_11() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "issue17429");
        let saved_by_kicad_11 = fixture("rule_area_settings_kicad11/before.kicad_pcb");
        std::fs::copy(saved_by_kicad_11, &board).unwrap();
        let cli = fake_kicad_cli(dir.path(), &report("kicad11"), ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(
            finding_indexes(&body),
            json!([[], [1], [], [], [2], [], [3], [], [], []])
        );
    }

    /// The same project with the `annular_width` marker's error type changed: a
    /// marker of another check on the same via excludes nothing, and one whose
    /// check is not known, or left out, is matched on its items alone.
    #[tokio::test]
    async fn a_kicad_11_marker_is_matched_on_the_check_it_names() {
        for (error_type, matched) in [
            (Some("DRCET_DANGLING_VIA"), json!([])),
            (Some("DRCET_LATER_CHECK"), json!([1])),
            (None, json!([1])),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = board(dir.path(), "kicad11");
            edit_marker(&board, 2, |marker| match error_type {
                Some(error_type) => marker["error_type"] = json!(error_type),
                None => {
                    marker.as_object_mut().unwrap().remove("error_type");
                }
            });
            let cli = fake_kicad_cli(dir.path(), &report("kicad11"), ["", ""]);
            let body = call(&cli, &board).await;
            assert_ne!(body["is_error"], true, "{error_type:?}: {body:#}");
            assert_eq!(
                body["exclusions"][2]["finding_indexes"], matched,
                "{error_type:?}"
            );
            assert_eq!(
                matches(&body)[2],
                json!(matched != json!([])),
                "{error_type:?}"
            );
        }
    }

    /// KiCad 11 leaves `items` out of a marker without any, as of a text variable
    /// on the drawing sheet.
    #[tokio::test]
    async fn a_kicad_11_marker_without_items_matches_a_finding_without_items() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "kicad11");
        edit_marker(&board, 2, |marker| {
            marker.as_object_mut().unwrap().remove("items");
        });
        let mut report = report("kicad11");
        report["violations"][1]["items"] = json!([]);
        let cli = fake_kicad_cli(dir.path(), &report, ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(finding_indexes(&body), json!([[2], [3], [1], [0]]));
    }

    /// KiCad 11 reads a KiCad 10 `text_thickness` key as its `line_width` check.
    /// Its project migration passes each stored key's check to `DRC_ITEM::Create`, where
    /// 11.0.0-rc1's `pcbnew/drc/drc_item.cpp:595` reads:
    /// `key = aErrorKey == wxS( "text_thickness" ) ? wxString( wxS( "line_width" ) ) : aErrorKey;`
    #[tokio::test]
    async fn a_text_thickness_key_matches_a_line_width_finding() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "issue17429");
        let project = board.with_extension("kicad_pro");
        let text = std::fs::read_to_string(&project).unwrap();
        std::fs::write(&project, text.replace("annular_width|", "text_thickness|")).unwrap();
        let report = report("issue17429")
            .to_string()
            .replace("\"annular_width\"", "\"line_width\"");
        let report = serde_json::from_str(&report).unwrap();
        let cli = fake_kicad_cli(dir.path(), &report, ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(matches(&body), vec![json!(true); 10]);
    }

    /// The via the key names is still dangling, but KiCad moved it, so the
    /// key, a bare string from before KiCad stored comments, excludes nothing.
    #[tokio::test]
    async fn a_key_that_excludes_no_finding_does_not_match() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "issue14008");
        let cli = fake_kicad_cli(dir.path(), &report("issue14008"), ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(
            body["exclusions"],
            json!([{
                "exclusion": "via_dangling|139050000|55475000|\
                              63bbfb0d-b742-4265-a65c-2888c8e24076|\
                              00000000-0000-0000-0000-000000000000",
                "comment": null,
                "matches_current_finding": false,
                "finding_indexes": [],
            }])
        );
        assert_eq!(body["excluded_findings"], json!([]));
    }

    /// A project with no `drc_exclusions`, as `create_project` writes one,
    /// stores none.
    #[tokio::test]
    async fn a_project_without_exclusions_lists_none() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "issue14008");
        std::fs::write(
            board.with_extension("kicad_pro"),
            r#"{"meta": {"version": 1}, "board": {"design_settings": {}}}"#,
        )
        .unwrap();
        let cli = fake_kicad_cli(dir.path(), &report("issue14008"), ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(body["count"], 0);
        assert_eq!(body["exclusions"], json!([]));
    }

    /// `issue17429`'s report with one excluded connection routed and the item
    /// of the via that key 0 names left out, as KiCad leaves out an item it
    /// cannot resolve: seven unconnected keys for six findings, and a finding
    /// any `annular_width` key can be.
    #[tokio::test]
    async fn a_key_the_report_cannot_place_is_null() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "issue17429");
        let mut report = report("issue17429");
        report["unconnected_items"].as_array_mut().unwrap().pop();
        report["violations"][1]["items"] = json!([]);
        let cli = fake_kicad_cli(dir.path(), &report, ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        let mut expected = vec![json!(null), json!(true), json!(true)];
        expected.extend(vec![json!(null); 7]);
        assert_eq!(matches(&body), expected);
        assert_eq!(body["exclusions"][0]["finding_indexes"], json!([1]));
    }

    /// A custom rule of severity `exclusion` excludes the moved via that the
    /// stale key names, so the via's only key is not proven to match.
    #[tokio::test]
    async fn a_key_a_custom_rule_may_stand_in_for_is_null() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path(), "issue14008");
        std::fs::copy(
            fixture("drc_exclusions_rule.kicad_dru"),
            board.with_extension("kicad_dru"),
        )
        .unwrap();
        let cli = fake_kicad_cli(dir.path(), &report("issue14008_rule"), ["", ""]);
        let body = call(&cli, &board).await;
        assert_ne!(body["is_error"], true, "{body:#}");
        assert_eq!(matches(&body), vec![json!(null)]);
        assert_eq!(body["exclusions"][0]["finding_indexes"], json!([0]));
    }

    /// A project or custom rules file saved while DRC ran could pair keys with
    /// findings of another state, so the result is refused, and the refusal
    /// adds no capture.
    #[tokio::test]
    async fn a_file_saved_during_drc_is_a_conflict() {
        for extension in ["kicad_pro", "kicad_dru"] {
            let dir = tempfile::tempdir().unwrap();
            let board = board(dir.path(), "issue14008");
            std::fs::write(board.with_extension("kicad_dru"), "(version 1)\n").unwrap();
            let saved = board.with_extension(extension);
            let cli = fake_kicad_cli(
                dir.path(),
                &report("issue14008"),
                [
                    &format!("printf ' ' >> '{}'", saved.display()),
                    &format!(">> \"{}\" echo.", saved.display()),
                ],
            );
            let handler = handler(&cli).await;
            let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
            let body = served(&handler, &board).await;
            assert_eq!(body["is_error"], true, "{extension}: {body:#}");
            assert_eq!(body["error"]["kind"], "conflict", "{extension}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("changed while DRC ran")
            );
            assert!(reporter.captured().is_empty(), "{extension}");
        }
    }

    /// A board without a project has no exclusions to list, and one whose
    /// project is not JSON, as a merge leaves it, has none to read. A project path
    /// that cannot be read stays a reportable failure, which proves capture is
    /// live; the refusal adds no capture.
    #[tokio::test]
    async fn a_board_without_a_readable_project_is_refused_without_a_report() {
        let dir = tempfile::tempdir().unwrap();
        let handler = handler(&crate::tools::cli::test_support::noop_cli(dir.path())).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let unreadable = dir.path().join("unreadable.kicad_pcb");
        std::fs::create_dir(unreadable.with_extension("kicad_pro")).unwrap();
        let body = served(&handler, &unreadable).await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body:#}");
        assert_eq!(reporter.captured().len(), 1, "capture is not live");

        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(fixture("specctra_two_resistors.kicad_pcb"), &board).unwrap();
        let body = served(&handler, &board).await;
        assert_eq!(body["is_error"], true, "{body:#}");
        assert_eq!(body["error"]["kind"], "file_not_found");
        assert_eq!(
            body["error"]["path"],
            copperpour_sexp::paths::display_path(&board.with_extension("kicad_pro"))
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("KiCad stores DRC exclusions in the .kicad_pro")
        );
        assert_eq!(reporter.captured().len(), 1, "the refusal was captured");

        std::fs::write(
            board.with_extension("kicad_pro"),
            "<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> theirs\n",
        )
        .unwrap();
        let body = served(&handler, &board).await;
        assert_eq!(body["is_error"], true, "{body:#}");
        assert_eq!(body["error"]["kind"], "malformed_file");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Cannot read DRC exclusions from")
        );
        assert_eq!(reporter.captured().len(), 1, "the refusal was captured");
    }
}
