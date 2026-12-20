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

use super::{ToolContext, ToolDef, board_source, drc, get_path};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::cli::DrcViolation;
use anyhow::Context;
use serde_json::{Value, json};
use std::path::Path;

const UNCONNECTED: &str = "unconnected_items";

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
         while DRC runs. It does not change exclusions: KiCad 10 has no supported API to add or remove an \
         exclusion, so do that in KiCad's DRC dialog. Reads the saved files, so exclusions \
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

struct Exclusion {
    key: String,
    comment: Option<String>,
}

impl Exclusion {
    fn check(&self) -> &str {
        self.key.split('|').next().unwrap_or_default()
    }

    /// Whether KiCad could have excluded `finding` by this key.
    fn can_be(&self, finding: &DrcViolation) -> bool {
        self.check() == finding.rule
            && (finding.rule == UNCONNECTED
                || finding.items.iter().all(|item| {
                    item.uuid
                        .as_deref()
                        .is_some_and(|uuid| self.key.split('|').any(|field| field == uuid))
                }))
    }
}

fn stored_exclusions(project: &Value) -> anyhow::Result<Vec<Exclusion>> {
    let Some(entries) = project.pointer("/board/design_settings/drc_exclusions") else {
        return Ok(Vec::new());
    };
    let entries = entries
        .as_array()
        .context("board.design_settings.drc_exclusions is not an array")?;
    entries
        .iter()
        .map(|entry| match entry {
            Value::String(key) => Ok(Exclusion {
                key: key.clone(),
                comment: None,
            }),
            Value::Array(pair) => match pair.as_slice() {
                [Value::String(key), Value::String(comment)] => Ok(Exclusion {
                    key: key.clone(),
                    comment: Some(comment.clone()),
                }),
                _ => anyhow::bail!("unrecognized DRC exclusion {entry}"),
            },
            _ => anyhow::bail!("unrecognized DRC exclusion {entry}"),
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
        .filter(|exclusion| exclusion.check() == UNCONNECTED)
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
            } else if exclusion.check() == UNCONNECTED {
                (found.len() == unconnected_keys).then_some(true)
            } else {
                (!rules_exclude && found.iter().any(|&finding| explaining[finding] == [index]))
                    .then_some(true)
            };
            (matches, found)
        })
        .collect()
}

async fn read_if_present(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    match tokio::fs::read(path).await {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

async fn handle_list_drc_exclusions(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let project_path = board.with_extension("kicad_pro");
    let rules_path = board.with_extension("kicad_dru");
    let Some(text) = read_if_present(&project_path).await? else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&project_path),
            format!(
                "No project file at {}. KiCad stores DRC exclusions in the .kicad_pro \
                 beside the board. No DRC was run.",
                project_path.display()
            ),
        ));
    };
    let rules = read_if_present(&rules_path).await?;
    let exclusions = match serde_json::from_slice(&text)
        .map_err(anyhow::Error::from)
        .and_then(|project: Value| stored_exclusions(&project))
    {
        Ok(exclusions) => exclusions,
        Err(error) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: project_path.display().to_string(),
                    reason: format!("{error:#}"),
                },
                format!(
                    "Cannot read DRC exclusions from {}: {error:#}. No DRC was run.",
                    project_path.display()
                ),
            ));
        }
    };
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

    let (report, evidence, snapshot) = match drc::run_check(ctx, &board, &json!({}), true).await? {
        Ok(check) => check,
        Err(refusal) => return Ok(refusal),
    };
    if read_if_present(&project_path).await?.as_ref() != Some(&text)
        || read_if_present(&rules_path).await? != rules
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![
                    project_path.display().to_string(),
                    rules_path.display().to_string(),
                ],
            },
            "The project or custom rules file changed while DRC ran. No result was accepted. \
             Retry when they are stable.",
        ));
    }
    let findings: Vec<&DrcViolation> = report.all().collect();
    let matches = match_exclusions(&exclusions, &findings, rules_exclude);
    let mut body = json!({
        "board": board,
        "project": project_path,
        "count": exclusions.len(),
        "exclusions": exclusions.iter().zip(matches).map(|(exclusion, (matches, found))| json!({
            "exclusion": exclusion.key,
            "comment": exclusion.comment,
            "matches_current_finding": matches,
            "finding_indexes": found,
        })).collect::<Vec<_>>(),
        "excluded_findings": findings.iter().map(|finding| {
            let mut json = drc::drc_finding_json(finding);
            json["comment"] = json!(finding.exclusion_comment);
            json
        }).collect::<Vec<_>>(),
        "ignored_checks": drc::ignored_check_keys(&report),
    });
    evidence.provenance(
        &mut body,
        ctx,
        &board,
        &snapshot,
        report.schematic_parity.is_some(),
    );
    body["sources"]["exclusions"] = json!(board_source::FROM_PROJECT_FILE);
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
