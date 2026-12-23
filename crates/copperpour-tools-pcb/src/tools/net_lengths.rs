//! `list_net_lengths`: KiCad's routed length of named nets, the skew of each
//! differential pair among them and the spread of named groups.
//!
//! KiCad 10.0.8 offers a net's length through no API command and no kicad-cli
//! export. Its DRC measures one for every net a `length` rule covers, and
//! prints it only for a net that fails the rule
//! (`pcbnew/drc/drc_test_provider_matched_length.cpp:86-128`). So the tool
//! runs kicad-cli's DRC on a copy of the saved board under one rule per net
//! asking a length no net reaches, and reads each net's length from its
//! violation. The figure is KiCad's own: tracks and arcs, vias over the
//! stackup height they span, and pad-to-die lengths, with its clipping inside
//! pads and vias, under the options DRC sets
//! (`pcbnew/drc/drc_test_provider_matched_length.cpp:413-418`).

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source;
use crate::tools::cli::DrcReport;
use crate::tools::cli_refusal::CliInput;
use crate::tools::pcb_components::escape_sexp_string;
use crate::tools::pcb_routing::wildcard_matches;
use crate::tools::{ToolContext, ToolDef, get_path, invalid_arg, opt_str_list};
use anyhow::Context;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// KiCad keeps at most 199 violations of one kind in a run
/// (`pcbnew/drc/drc_engine.cpp:61,931-936,2283-2286`), and each net here is
/// one.
const MAX_NETS: usize = 199;

/// The minimum each net's rule asks, in mm: every net the rule covers that is
/// shorter fails it.
const UNREACHABLE_MM: f64 = 2000.0;

/// Each rule's name, before its index.
const RULE_PREFIX: &str = "copperpour_net_length_";

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "list_net_lengths",
        "Report the routed length of named nets as KiCad's DRC measures it for a `length` \
         rule (tracks, arcs, vias over the stackup height they span, pad-to-die lengths), \
         the skew of each differential pair among them (+/- or P/N; positive less negative) \
         and the spread of named groups (longest less shortest). Runs kicad-cli's DRC on a \
         copy of the saved board under the project's settings and one temporary rule per \
         net; changes nothing. Refuses a net a KiCad rule condition cannot name alone: it \
         compares without case, reads * and ? as wildcards and expands ${...}.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "nets": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "minItems": 1,
                    "maxItems": MAX_NETS,
                    "uniqueItems": true,
                    "description": "Exact net names, as the board spells them; at most 199, the violations KiCad keeps of one kind"
                },
                "net_groups": {
                    "type": "object",
                    "description": "Optional group name to the names of two or more of its nets, each also in `nets`, e.g. {\"byte0\": [\"/DQ0\", \"/DQ1\"]}",
                    "additionalProperties": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 2,
                        "uniqueItems": true
                    }
                }
            },
            "required": ["board", "nets"]
        }),
        |args, ctx| async move { handle_list_net_lengths(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::CliSaved)
}

async fn handle_list_net_lengths(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let nets = match opt_str_list(args, "nets") {
        Ok(Some(nets)) => nets,
        Ok(None) => return Ok(invalid_arg("nets", "missing")),
        Err(refusal) => return Ok(refusal),
    };
    let groups = match net_groups(args, &nets) {
        Ok(groups) => groups,
        Err(refusal) => return Ok(refusal),
    };

    let board = CliInput {
        path: &board_path,
        field: "board",
        operation: "list_net_lengths",
    };
    let text = match super::read_file_or_refusal(&board_path, "Board file", "Cannot read board") {
        Ok(Ok(text)) => text,
        Ok(Err(refusal)) => return Ok(refusal),
        Err(error) => return board.open_refusal().ok().flatten().ok_or(error),
    };
    let tree = match copperpour_sexp::parse_sexp(&text) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(super::malformed_file_refusal(
                &board_path,
                "Cannot read board",
                format!("malformed_sexp: {error}"),
            ));
        }
    };
    let names = copperpour_sexp::net::collect_net_keys(&tree);
    let faults: Vec<String> = nets
        .iter()
        .filter_map(|net| condition_fault(net, &names))
        .collect();
    if !faults.is_empty() {
        return Ok(invalid_arg("nets", faults.join("; ")));
    }
    let unknown: Vec<&str> = nets
        .iter()
        .filter(|net| !names.contains(*net))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Ok(invalid_arg(
            "nets",
            format!("the board has no net named {}", quoted(&unknown)),
        ));
    }
    let project_path = board_path.with_extension("kicad_pro");
    let project =
        match super::read_optional_file_or_refusal(&project_path, "Cannot read project file")? {
            Ok(None) => None,
            Ok(Some(text)) => match length_check_on(&text) {
                Ok(text) => Some(text),
                Err(error) => {
                    return Ok(super::malformed_file_refusal(
                        &project_path,
                        "Cannot read project file",
                        format!("malformed_json: {error}"),
                    ));
                }
            },
            Err(refusal) => return Ok(refusal),
        };

    let kicad_cli = &ctx.config.kicad_cli;
    let run = run_lengths(kicad_cli, &board_path, &text, project.as_deref(), &nets).await;
    let report = match run {
        Ok(report) => report,
        Err(error) => {
            return board.cli_refusal(error.as_ref(), kicad_cli).ok_or(error);
        }
    };
    let lengths = figures(&report, nets.len())?;
    let missing: Vec<&str> = nets
        .iter()
        .zip(&lengths)
        .filter(|(_, length)| length.is_none())
        .map(|(net, _)| net.as_str())
        .collect();
    if !missing.is_empty() {
        return Ok(invalid_arg(
            "nets",
            format!(
                "KiCad's DRC gave no length for {}: it gives none for a net with no track, \
                 arc, via or pad, nor for one of 2000 mm or more",
                quoted(&missing)
            ),
        ));
    }
    let length_of: HashMap<&str, f64> = nets
        .iter()
        .map(String::as_str)
        .zip(lengths.into_iter().flatten())
        .collect();

    let mut body = json!({
        "count": nets.len(),
        "nets": nets
            .iter()
            .map(|net| json!({ "net": net, "length_mm": length_of[net.as_str()] }))
            .collect::<Vec<_>>(),
        "pairs": pairs(&nets, &length_of),
        "groups": groups
            .iter()
            .map(|(name, members)| spread(name, members, &length_of))
            .collect::<Vec<_>>(),
    });
    board_source::provenance(
        &mut body,
        json!({
            "board": board_source::FROM_SAVED_BOARD,
            "lengths": board_source::FROM_KICAD_CLI,
        }),
        board_source::saved_snapshot_evidence(ctx, &board_path),
    );
    Ok(CallToolResult::json(&body))
}

/// The caller's `net_groups`, each of whose nets must also be in `nets`.
fn net_groups(args: &Value, nets: &[String]) -> Result<Vec<(String, Vec<String>)>, CallToolResult> {
    let mut groups = Vec::new();
    for (name, members) in args["net_groups"].as_object().into_iter().flatten() {
        let members: Vec<String> = serde_json::from_value(members.clone())
            .map_err(|error| invalid_arg(&format!("net_groups.{name}"), error.to_string()))?;
        let outside: Vec<&str> = members
            .iter()
            .filter(|member| !nets.contains(*member))
            .map(String::as_str)
            .collect();
        if !outside.is_empty() {
            return Err(invalid_arg(
                "net_groups",
                format!(
                    "group '{name}' names nets not in `nets`: {}",
                    quoted(&outside)
                ),
            ));
        }
        groups.push((name.clone(), members));
    }
    Ok(groups)
}

/// Why KiCad's condition `A.NetName == '<net>'` would not cover `net` alone on
/// a board whose nets are `names`, or `None` when it would. KiCad 10.0.8
/// expands text variables in each line of a rules file before it parses it
/// (`pcbnew/drc/drc_engine.cpp:692-694`). It compares two strings without
/// case (`IsSameAs(…, false)`), and as a wildcard when the quoted one holds
/// `*` or `?` (`common/libeval_compiler/libeval_compiler.cpp:134-139,1081`),
/// upper-casing both (`common/string_utils.cpp:909-930`). Inside the quotes a
/// backslash escapes the quote after it, so a name that ends in one cannot be
/// written (`common/libeval_compiler/libeval_compiler.cpp:224-232`).
fn condition_fault(net: &str, names: &HashSet<String>) -> Option<String> {
    if net.contains("${") {
        return Some(format!(
            "'{net}' holds '${{', which KiCad expands as a text variable in a rule"
        ));
    }
    if net.ends_with('\\') {
        return Some(format!(
            "'{net}' ends in a backslash, which a KiCad rule condition cannot quote"
        ));
    }
    let pattern = net.to_uppercase();
    let wildcard = pattern.contains(['*', '?']);
    let mut also: Vec<&str> = names
        .iter()
        .filter(|name| name.as_str() != net)
        .filter(|name| {
            let name = name.to_uppercase();
            if wildcard {
                wildcard_matches(&pattern, &name)
            } else {
                pattern == name
            }
        })
        .map(String::as_str)
        .collect();
    if also.is_empty() {
        return None;
    }
    also.sort_unstable();
    Some(format!(
        "a KiCad rule condition naming '{net}' also covers {}",
        quoted(&also)
    ))
}

/// kicad-cli's DRC on a copy of the board `text` read from `board_path`, beside
/// `project`, if the board has one, and under [`length_rules`].
async fn run_lengths(
    cli: &str,
    board_path: &Path,
    text: &str,
    project: Option<&str>,
    nets: &[String],
) -> anyhow::Result<DrcReport> {
    let dir = tempfile::tempdir()?;
    let copy = dir.path().join(
        board_path
            .file_name()
            .context("the board path names no file")?,
    );
    tokio::fs::write(&copy, text).await?;
    if let Some(project) = project {
        tokio::fs::write(copy.with_extension("kicad_pro"), project).await?;
    }
    tokio::fs::write(copy.with_extension("kicad_dru"), length_rules(nets)).await?;
    crate::tools::cli::run_drc(cli, &copy, false).await
}

/// The project file with `length_out_of_range` at error and all else as it
/// was. The copy keeps the project's settings, among them whether a via counts
/// its stackup height (`pcbnew/board_design_settings.cpp:266-267`,
/// `pcbnew/length_delay_calculation/length_delay_calculation.cpp:281`); a check
/// the project ignores reports nothing (`pcbnew/drc/drc_engine.cpp:931-936,2283-2286`).
/// A file that names no severities leaves every check at KiCad's default,
/// error (`pcbnew/board_design_settings.cpp:168-169`).
fn length_check_on(project: &str) -> serde_json::Result<String> {
    let mut settings: Value = serde_json::from_str(project)?;
    if let Some(severities) = settings
        .pointer_mut("/board/design_settings/rule_severities")
        .and_then(Value::as_object_mut)
    {
        severities.insert("length_out_of_range".into(), json!("error"));
    }
    serde_json::to_string_pretty(&settings)
}

/// One rule per net, covering it alone and asking a length it does not reach.
fn length_rules(nets: &[String]) -> String {
    let mut text = String::from("(version 1)\n");
    for (index, net) in nets.iter().enumerate() {
        let condition = format!("A.NetName == '{}'", net.replace('\'', "\\'"));
        text += &format!(
            "\n(rule \"{RULE_PREFIX}{index}\"\n  (condition \"{}\")\n  (constraint length (min {UNREACHABLE_MM}mm)))\n",
            escape_sexp_string(&condition)
        );
    }
    text
}

/// Each net's length, in the order of [`length_rules`], from the report of a
/// run under them. A `length_out_of_range` violation names the rule it broke;
/// its length is the one number after that name below the rule's minimum, in
/// mm, kicad-cli's default unit. KiCad translates the text and writes numbers
/// as its language does, some with a decimal comma. A violation that names a
/// rule and holds no such number is an error.
fn figures(report: &DrcReport, count: usize) -> anyhow::Result<Vec<Option<f64>>> {
    let mut lengths = vec![None; count];
    for violation in &report.violations {
        if violation.rule != "length_out_of_range" {
            continue;
        }
        let Some((index, rest)) = rule_of(&violation.description, count) else {
            continue;
        };
        let below: Vec<f64> = rest
            .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
            .filter_map(|token| token.replace(',', ".").parse::<f64>().ok())
            .filter(|mm| *mm < UNREACHABLE_MM)
            .collect();
        let [mm] = below.as_slice() else {
            anyhow::bail!(
                "KiCad's DRC names rule '{RULE_PREFIX}{index}' in a violation that holds no \
                 single length below its minimum: '{}'",
                violation.description
            );
        };
        lengths[index] = Some(*mm);
    }
    Ok(lengths)
}

/// The index of the rule `description` names, below `count`, and the text
/// after its name.
fn rule_of(description: &str, count: usize) -> Option<(usize, &str)> {
    let (_, rest) = description.split_once(RULE_PREFIX)?;
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let index: usize = rest[..digits].parse().ok()?;
    (index < count).then_some((index, &rest[digits..]))
}

/// Each pair of `nets` KiCad couples by name, as `BOARD::DpCoupledNet` reads
/// them (`pcbnew/board.cpp:2729-2789`), with the positive net's length less the
/// negative's.
fn pairs(nets: &[String], length_of: &HashMap<&str, f64>) -> Vec<Value> {
    nets.iter()
        .filter_map(
            |net| match super::netclass_pattern::pcb_diff_pair_peer(net) {
                Some((true, peer)) => length_of.get(peer.as_str()).map(|negative| {
                    json!({
                        "positive": net,
                        "negative": peer,
                        "skew_mm": round(length_of[net.as_str()] - negative),
                    })
                }),
                _ => None,
            },
        )
        .collect()
}

/// A group's longest and shortest net, the first of equals, and the difference.
fn spread(name: &str, members: &[String], length_of: &HashMap<&str, f64>) -> Value {
    let length = |net: &&String| length_of[net.as_str()];
    let longest = members
        .iter()
        .reduce(|a, b| if length(&b) > length(&a) { b } else { a });
    let shortest = members
        .iter()
        .reduce(|a, b| if length(&b) < length(&a) { b } else { a });
    json!({
        "name": name,
        "longest": longest,
        "shortest": shortest,
        "spread_mm": longest
            .zip(shortest)
            .map(|(longest, shortest)| round(length(&longest) - length(&shortest))),
    })
}

/// To KiCad's 0.0001 mm, so a difference carries no float residue.
fn round(mm: f64) -> f64 {
    (mm * 1e4).round() / 1e4
}

fn quoted(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::tools::ServerConfig;

    use copperpour_tool_api::test_support::fixture_path as fixture;

    /// The fixture board, built by pcbnew 10.0.8 (see its README), in a
    /// directory of its own.
    fn board() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            fixture("pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb"),
            &board,
        )
        .unwrap();
        (dir, board)
    }

    /// KiCad's project file, with `length_out_of_range` at ignore as
    /// `set_drc_severity` writes it.
    fn project_ignoring_lengths() -> Value {
        let text =
            std::fs::read_to_string(fixture("netclass_diff_pair_kicad10.kicad_pro")).unwrap();
        let mut project: Value = serde_json::from_str(&text).unwrap();
        project["board"]["design_settings"]["rule_severities"]["length_out_of_range"] =
            json!("ignore");
        project
    }

    fn names(nets: &[&str]) -> Vec<String> {
        nets.iter().map(|net| net.to_string()).collect()
    }

    /// A kicad-cli that keeps the rules file and the project file beside the
    /// board it is given, the last argument, as `rules` and `project` in
    /// `seen`, and writes kicad-cli 10.0.8's report for the fixture board under
    /// `net_lengths_kicad10.kicad_dru` to its `--output` path, `$4` in
    /// `drc_args`.
    fn fake_kicad_cli(dir: &Path, seen: &Path) -> std::path::PathBuf {
        fake_kicad_cli_writing("net_lengths_kicad10.drc.json", dir, seen)
    }

    /// [`fake_kicad_cli`], writing the fixture `report`.
    fn fake_kicad_cli_writing(report: &str, dir: &Path, seen: &Path) -> std::path::PathBuf {
        let report = fixture(report);
        let (rules, project) = (seen.join("rules"), seen.join("project"));
        crate::tools::cli::test_support::write_script(
            dir,
            "kicad-cli",
            &format!(
                "#!/bin/sh\nfor board; do :; done\nstem=\"${{board%.kicad_pcb}}\"\n\
                 cp \"$stem.kicad_dru\" \"{}\" || exit 1\n\
                 if [ -f \"$stem.kicad_pro\" ]; then cp \"$stem.kicad_pro\" \"{}\" || exit 1; fi\n\
                 cp \"{}\" \"$4\" || exit 1\nexit 0\n",
                rules.display(),
                project.display(),
                report.display()
            ),
            &format!(
                "@echo off\r\ncopy /y \"%~dpn8.kicad_dru\" \"{}\" >nul || exit /b 1\r\n\
                 if exist \"%~dpn8.kicad_pro\" copy /y \"%~dpn8.kicad_pro\" \"{}\" >nul || exit /b 1\r\n\
                 copy /y \"{}\" \"%~4\" >nul || exit /b 1\r\nexit /b 0\r\n",
                rules.display(),
                project.display(),
                report.display()
            ),
        )
    }

    async fn call(kicad_cli: &str, arguments: Value) -> Value {
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            kicad_cli: kicad_cli.to_string(),
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "list_net_lengths", "arguments": arguments}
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

    /// The rules run are the first three of those kicad-cli ran for the
    /// fixture report, which holds a fourth net's rule.
    #[tokio::test]
    async fn each_length_is_read_from_its_nets_rule() {
        let (dir, board) = board();
        let seen = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(dir.path(), seen.path());
        let body = call(
            &cli.display().to_string(),
            json!({"board": board, "nets": ["ARCS", "R1_PAD1", "THREE"]}),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["count"], 3, "{body}");
        assert_eq!(
            body["nets"],
            json!([
                {"net": "ARCS", "length_mm": 17.9333},
                {"net": "R1_PAD1", "length_mm": 1.5},
                {"net": "THREE", "length_mm": 7.0}
            ])
        );
        assert_eq!(body["sources"]["lengths"], "kicad_cli", "{body}");
        assert_eq!(
            body["source_evidence"]["reason"], "saved_snapshot_only",
            "{body}"
        );
        let rules = std::fs::read_to_string(seen.path().join("rules")).unwrap();
        assert!(
            std::fs::read_to_string(fixture("net_lengths_kicad10.kicad_dru"))
                .unwrap()
                .starts_with(&rules),
            "{rules}"
        );
    }

    /// kicad-cli's own report in German: `tatsächlich: 17,9333 mm`.
    #[tokio::test]
    async fn a_length_with_a_decimal_comma_is_read() {
        let (dir, board) = board();
        let seen = tempfile::tempdir().unwrap();
        let cli =
            fake_kicad_cli_writing("net_lengths_kicad10_de.drc.json", dir.path(), seen.path());
        let body = call(
            &cli.display().to_string(),
            json!({"board": board, "nets": ["ARCS", "R1_PAD1", "THREE"]}),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["nets"],
            json!([
                {"net": "ARCS", "length_mm": 17.9333},
                {"net": "R1_PAD1", "length_mm": 1.5},
                {"net": "THREE", "length_mm": 7.0}
            ])
        );
    }

    #[tokio::test]
    async fn a_net_kicad_reports_no_length_for_is_refused() {
        let (dir, board) = board();
        let seen = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(dir.path(), seen.path());
        let body = call(
            &cli.display().to_string(),
            json!({"board": board, "nets": ["ARCS", "R1_PAD1", "THREE", "COPPER_GRAPHIC"]}),
        )
        .await;
        assert_eq!(body["is_error"], true, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "nets", "{body}");
        assert!(
            body.to_string()
                .contains("KiCad's DRC gave no length for 'COPPER_GRAPHIC'"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn a_group_spread_is_its_longest_length_less_its_shortest() {
        let (dir, board) = board();
        let seen = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(dir.path(), seen.path());
        let body = call(
            &cli.display().to_string(),
            json!({"board": board, "nets": ["ARCS", "R1_PAD1", "THREE"],
                   "net_groups": {"all": ["THREE", "ARCS", "R1_PAD1"]}}),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["groups"],
            json!([{"name": "all", "longest": "ARCS", "shortest": "R1_PAD1", "spread_mm": 16.4333}])
        );
    }

    #[tokio::test]
    async fn the_copy_reports_lengths_a_project_ignores() {
        let (dir, board) = board();
        let mut project = project_ignoring_lengths();
        std::fs::write(board.with_extension("kicad_pro"), project.to_string()).unwrap();
        let seen = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(dir.path(), seen.path());
        let body = call(
            &cli.display().to_string(),
            json!({"board": board, "nets": ["ARCS"]}),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        let run: Value =
            serde_json::from_str(&std::fs::read_to_string(seen.path().join("project")).unwrap())
                .unwrap();
        project["board"]["design_settings"]["rule_severities"]["length_out_of_range"] =
            json!("error");
        assert_eq!(run, project);
    }

    /// Net names no KiCad file of ours carries: the quoting is the tool's.
    #[test]
    fn a_quote_in_a_net_name_is_escaped_for_the_condition_and_the_file() {
        assert_eq!(
            length_rules(&names(&["it's", "a\"b"])),
            "(version 1)\n\
             \n(rule \"copperpour_net_length_0\"\n  (condition \"A.NetName == 'it\\\\'s'\")\n  \
             (constraint length (min 2000mm)))\n\
             \n(rule \"copperpour_net_length_1\"\n  (condition \"A.NetName == 'a\\\"b'\")\n  \
             (constraint length (min 2000mm)))\n"
        );
    }

    fn report(description: &str) -> DrcReport {
        serde_json::from_value(json!({"violations": [{
            "severity": "error", "rule": "length_out_of_range", "items": [],
            "description": description,
        }]}))
        .unwrap()
    }

    /// A description KiCad would write for a thirteenth rule, whose index
    /// begins as the second's does.
    #[test]
    fn a_violation_is_its_rules_by_the_whole_index() {
        let lengths = figures(
            &report("Track length out of range (rule 'copperpour_net_length_12' min length 2000.0000 mm; actual 3.2500 mm)"),
            13,
        )
        .unwrap();
        assert_eq!((lengths[1], lengths[12]), (None, Some(3.25)));
    }

    /// The detail text of some of KiCad 10.0.9's translations
    /// (`translation/pofiles/*.po`), with the number format of each language:
    /// commas of the text itself are not part of a number.
    #[test]
    fn a_length_is_read_in_each_language() {
        for description in [
            "(rule 'copperpour_net_length_0' min length 2000.0000 mm; actual 3.0500 mm)",
            "(Regel \"copperpour_net_length_0\" Mindestlänge: 2000,0000 mm; tatsächlich: 3,0500 mm)",
            "(règle 'copperpour_net_length_0' longueur min: 2000,0000 mm; réelle: 3,0500 mm)",
            "(reguła 'copperpour_net_length_0' minimalna długość 2000,0000 mm; obecnie 3,0500 mm)",
            "(约束条件 规则 'copperpour_net_length_0' 中, 最小长度 2000.0000 mm; 实际 3.0500 mm)",
        ] {
            let lengths = figures(&report(description), 1).unwrap();
            assert_eq!(lengths, [Some(3.05)], "{description}");
        }
    }

    /// A description KiCad never writes: the minimum alone.
    #[test]
    fn a_violation_naming_a_rule_with_no_length_is_an_error() {
        let error = figures(
            &report("Track length out of range (rule 'copperpour_net_length_0' min length 2000.0000 mm)"),
            1,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("holds no single length"),
            "{error}"
        );
    }

    /// Lengths of the caller's choosing: the skew is the tool's arithmetic.
    #[test]
    fn a_pair_skew_is_the_positive_length_less_the_negative() {
        let nets = names(&["/DQS0_N", "/DQS0_P", "/CLK+", "/CLK-", "/DQ0"]);
        let length_of: HashMap<&str, f64> = nets
            .iter()
            .map(String::as_str)
            .zip([22.4429, 18.96, 12.8938, 21.3215, 30.0])
            .collect();
        assert_eq!(
            pairs(&nets, &length_of),
            vec![
                json!({"positive": "/DQS0_P", "negative": "/DQS0_N", "skew_mm": -3.4829}),
                json!({"positive": "/CLK+", "negative": "/CLK-", "skew_mm": -8.4277}),
            ]
        );
    }

    fn live_cli() -> String {
        std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string())
    }

    /// Live, against a real kicad-cli on the fixture board: each net's length
    /// as KiCad 10.0.8's DRC prints it.
    ///
    ///     KICAD_CLI=/usr/bin/kicad-cli \
    ///     cargo test -p copperpour-tools-pcb --lib net_lengths::tests::live -- --ignored
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_kicad_cli_gives_each_nets_length() {
        let (_dir, board) = board();
        let body = call(
            &live_cli(),
            json!({"board": board,
                   "nets": ["ARCS", "R1_PAD1", "THREE", "FLAT", "U1_PAD2"]}),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["nets"],
            json!([
                {"net": "ARCS", "length_mm": 17.9333},
                {"net": "R1_PAD1", "length_mm": 1.5},
                {"net": "THREE", "length_mm": 7.0},
                {"net": "FLAT", "length_mm": 4.0},
                {"net": "U1_PAD2", "length_mm": 0.0}
            ])
        );
    }

    /// Live, as above, beside a project that ignores `length_out_of_range`.
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_kicad_cli_gives_lengths_a_project_ignores() {
        let (_dir, board) = board();
        std::fs::write(
            board.with_extension("kicad_pro"),
            project_ignoring_lengths().to_string(),
        )
        .unwrap();
        let body = call(&live_cli(), json!({"board": board, "nets": ["ARCS"]})).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["nets"], json!([{"net": "ARCS", "length_mm": 17.9333}]));
    }
}
