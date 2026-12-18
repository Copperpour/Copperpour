use crate::mcp::handler::McpHandler;
use crate::test_support::{
    core_fixture, native_project, ok_json, result_json, served_call, write_executable_script,
    RecordingCaptureSink,
};
use crate::tools::{sch_transfer::test_support::snapshot, ServerConfig};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const ROOT: &str = "/d75aba11-4ba7-43f8-8329-c7fe6ec33ca1";
const LEFT: &str = "3a2d4b9b-b76b-49f8-9e15-440285c11c86";
const RIGHT: &str = "09b8c3fb-0c31-4d77-a61a-5516ad6f2489";
const GATE: &str = "174cf489-d661-4e4e-a0c7-018635b69417";

fn fixture() -> PathBuf {
    core_fixture("project_connectivity_kicad10")
}

fn channels(dir: &Path) -> PathBuf {
    for file in [
        "channels.kicad_sch",
        "gate.kicad_sch",
        "cell.kicad_sch",
        "before.xml",
        "after.xml",
        "changed.kicad_sch",
    ] {
        fs::copy(fixture().join(file), dir.join(file)).unwrap();
    }
    dir.join("channels.kicad_sch")
}

// Replay KiCad's two exports, selected by the bytes of the child alone.
const EXPORT: &str = r#"
test "$1 $2 $3 $4 $6 $7" = "sch export netlist --output --format kicadxml"
test "$8" = "$dir/channels.kicad_sch"
if cmp -s "$dir/gate.kicad_sch" "$dir/changed.kicad_sch"; then
    cp "$dir/after.xml" "$5"
else
    cp "$dir/before.xml" "$5"
fi
"#;

async fn handler(dir: &Path, script: &str) -> McpHandler {
    let cli = dir.join("export");
    write_executable_script(
        &cli,
        format!("#!/bin/sh\nset -eu\ndir=$(dirname \"$0\")\n{script}\n"),
    );
    crate::test_handler(ServerConfig {
        kicad_cli: cli.to_str().unwrap().into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn ask(handler: &McpHandler, root: &Path, tool: &str, mut args: Value) -> Value {
    args["schematic"] = json!(root);
    args["scope"] = json!("project");
    ok_json(&served_call(handler, tool, args).await)
}

fn pin(reference: &str, pin: &str, sheet: &str) -> Value {
    let path = if sheet.is_empty() {
        ROOT.to_owned()
    } else {
        format!("{ROOT}/{sheet}")
    };
    json!({"reference":reference, "pin":pin, "sheet_path":path})
}

#[tokio::test]
async fn served_queries_agree_with_kicad_per_pin_not_per_component() {
    let dir = tempfile::tempdir().unwrap();
    let root = channels(dir.path());
    let h = handler(dir.path(), EXPORT).await;
    let before = snapshot(dir.path());
    for (name, members) in [
        ("/A", vec![pin("R1", "1", LEFT), pin("U1", "6", "")]),
        (
            "B",
            vec![
                pin("R2", "1", RIGHT),
                pin("U1", "1", ""),
                pin("U1", "3", GATE),
            ],
        ),
        ("/Gate/LONE", vec![pin("U1", "4", GATE)]),
        ("/Left/LOCAL", vec![pin("R1", "2", LEFT)]),
        ("/Right/LOCAL", vec![pin("R2", "2", RIGHT)]),
    ] {
        let net = ask(&h, &root, "get_net_connections", json!({"net":name})).await;
        assert_eq!(
            net,
            json!({"scope":"project","source":"saved_kicad_netlist","schematic":root,"net":name,"pins":members})
        );
        for member in &members {
            for tool in ["get_pin_connections", "get_pin_net_name"] {
                let result = ask(
                    &h,
                    &root,
                    tool,
                    json!({"reference":member["reference"],"pin_number":member["pin"]}),
                )
                .await;
                assert_eq!(result["net"], name);
                assert_eq!(result["pins"], json!(members));
                assert_eq!(result["sheet_path"], member["sheet_path"]);
                assert_eq!(result["pin"], member["pin"]);
                assert_eq!(result["reference"], member["reference"]);
            }
        }
    }
    let groups = ask(&h, &root, "get_net_components", json!({"net":"B"})).await;
    assert_eq!(
        groups["components"],
        json!([
            {"reference":"R2","pins":[pin("R2","1",RIGHT)]},
            {"reference":"U1","pins":[pin("U1","1",""),pin("U1","3",GATE)]}
        ])
    );
    let component = ask(&h, &root, "get_component_nets", json!({"reference":"U1"})).await;
    assert_eq!(component["reference"], "U1");
    assert_eq!(
        component["pins"],
        json!([
            {"reference":"U1","pin":"6","net":"/A","sheet_path":ROOT},
            {"reference":"U1","pin":"4","net":"/Gate/LONE","sheet_path":format!("{ROOT}/{GATE}")},
            {"reference":"U1","pin":"1","net":"B","sheet_path":ROOT},
            {"reference":"U1","pin":"3","net":"B","sheet_path":format!("{ROOT}/{GATE}")}
        ])
    );
    let singles = ask(&h, &root, "find_single_pin_nets", json!({})).await;
    assert_eq!(singles["single_pin_net_count"], 3);
    assert_eq!(
        singles["nets"],
        json!([
            {"net":"/Gate/LONE","pin_count":1,"pins":[pin("U1","4",GATE)]},
            {"net":"/Left/LOCAL","pin_count":1,"pins":[pin("R1","2",LEFT)]},
            {"net":"/Right/LOCAL","pin_count":1,"pins":[pin("R2","2",RIGHT)]}
        ])
    );
    assert_eq!(
        ask(&h, &root, "get_net_connections", json!({"net":"A"})).await["net"],
        "/A"
    );
    assert_eq!(snapshot(dir.path()), before);
}

#[tokio::test]
async fn child_save_changes_the_next_answer_without_changing_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = channels(dir.path());
    let h = handler(dir.path(), EXPORT).await;
    let args = json!({"reference":"U1","pin_number":"3"});
    let before = ask(&h, &root, "get_pin_connections", args.clone()).await;
    assert_eq!(before["net"], "B");
    fs::copy(
        fixture().join("changed.kicad_sch"),
        dir.path().join("gate.kicad_sch"),
    )
    .unwrap();
    let after = ask(&h, &root, "get_pin_connections", args).await;
    assert_eq!(after["net"], "C");
    assert_eq!(after["pins"], json!([pin("U1", "3", GATE)]));
    assert_eq!(
        fs::read(root).unwrap(),
        fs::read(fixture().join("channels.kicad_sch")).unwrap()
    );
}

#[tokio::test]
async fn only_project_scope_requires_an_export() {
    let dir = tempfile::tempdir().unwrap();
    let root = channels(dir.path());
    let h = handler(dir.path(), "echo 'export failed' >&2\nexit 1").await;
    let reports = RecordingCaptureSink::install(&h);
    for (tool, mut args) in [
        (
            "get_pin_connections",
            json!({"reference":"U1","pin_number":"6"}),
        ),
        (
            "get_pin_net_name",
            json!({"reference":"U1","pin_number":"6"}),
        ),
        ("get_component_nets", json!({"reference":"U1"})),
        ("get_net_connections", json!({"net":"A"})),
        ("get_net_components", json!({"net":"A"})),
        ("find_single_pin_nets", json!({})),
    ] {
        args["schematic"] = json!(root);
        let omitted = ok_json(&served_call(&h, tool, args.clone()).await);
        args["scope"] = json!("sheet");
        assert_eq!(ok_json(&served_call(&h, tool, args.clone()).await), omitted);
        assert!(omitted.get("scope").is_none());
        args["scope"] = json!("project");
        refused(&h, &root, tool, args, "plan_blocked", "export failed").await;
    }
    assert!(reports.captured().is_empty());
}

#[tokio::test]
async fn single_pin_query_skips_flagged_pins_and_counts_unmarked_opens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("carried-no-connect.kicad_sch");
    fs::copy(
        core_fixture("region_cleanup_kicad10/carried-no-connect.kicad_sch"),
        &root,
    )
    .unwrap();
    fs::copy(fixture().join("carried.xml"), dir.path().join("before.xml")).unwrap();
    let h = handler(dir.path(), r#"cp "$dir/before.xml" "$5""#).await;
    let singles = ask(&h, &root, "find_single_pin_nets", json!({})).await;
    let names: Vec<_> = singles["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| &n["net"])
        .collect();
    assert_eq!(
        names,
        ["unconnected-(U1-GND-Pad1)", "unconnected-(U1-VO-Pad2)"]
    );
}

async fn refused(
    h: &McpHandler,
    root: &Path,
    tool: &str,
    mut args: Value,
    kind: &str,
    reason: &str,
) -> Value {
    let before = snapshot(root.parent().unwrap());
    args["schematic"] = json!(root);
    args.as_object_mut()
        .unwrap()
        .entry("scope")
        .or_insert(json!("project"));
    let result = served_call(h, tool, args).await;
    let body = result_json(&result);
    assert!(result.is_error, "{body}");
    assert_eq!(body["error"]["kind"], kind, "{body}");
    assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
    assert_eq!(snapshot(root.parent().unwrap()), before);
    body["error"].clone()
}

#[tokio::test]
async fn ambiguous_and_unknown_selectors_never_pick_a_first_match() {
    let dir = tempfile::tempdir().unwrap();
    let root = channels(dir.path());
    let h = handler(dir.path(), EXPORT).await;
    let reports = RecordingCaptureSink::install(&h);
    let err = refused(
        &h,
        &root,
        "get_net_connections",
        json!({"net":"LOCAL"}),
        "ambiguous_target",
        "LOCAL",
    )
    .await;
    assert_eq!(err["candidates"], json!(["/Left/LOCAL", "/Right/LOCAL"]));
    for (tool, args, reason) in [
        ("get_net_components", json!({"net":"UNKNOWN"}), "UNKNOWN"),
        ("get_component_nets", json!({"reference":"R3"}), "R3"),
        (
            "get_pin_connections",
            json!({"reference":"R1","pin_number":"3"}),
            "R1.3",
        ),
    ] {
        refused(&h, &root, tool, args, "stale_target", reason).await;
    }
    for scope in [json!("projects"), Value::Null] {
        let direct = super::super::tool_call_support::call_result_at(
            &root,
            "find_single_pin_nets",
            json!({"scope":scope}),
        )
        .await;
        assert!(direct.is_error);
        assert_eq!(result_json(&direct)["error"]["kind"], "invalid_argument");
        let err = refused(
            &h,
            &root,
            "find_single_pin_nets",
            json!({"scope":scope}),
            "invalid_argument",
            "scope",
        )
        .await;
        assert_eq!(err["field"], "scope");
    }
    fs::copy(
        fixture().join("duplicate.kicad_sch"),
        dir.path().join("cell.kicad_sch"),
    )
    .unwrap();
    let err = refused(
        &h,
        &root,
        "get_component_nets",
        json!({"reference":"R1"}),
        "ambiguous_target",
        "R1",
    )
    .await;
    let uuid = "a2eb4fa6-7c40-489b-9792-c63702d748ae";
    assert_eq!(
        err["candidates"],
        json!([
            format!("{ROOT}/{LEFT}/{uuid}"),
            format!("{ROOT}/{RIGHT}/{uuid}")
        ])
    );
    // The other project takes the placed R1, whereas Right records R2.
    let child = dir.path().join("cell.kicad_sch");
    fs::copy(fixture().join("cell.kicad_sch"), &child).unwrap();
    let command = copperpour_sexp::SchematicCommand::ensure_symbol_instance_path(
        &fs::read_to_string(&child).unwrap(),
        "other",
        &format!("{ROOT}/{RIGHT}"),
        "Link shared child",
    )
    .unwrap()
    .unwrap();
    copperpour_sexp::commit_command(&child, &command).unwrap();
    let err = refused(
        &h,
        &root,
        "get_component_nets",
        json!({"reference":"R2"}),
        "ambiguous_target",
        "Multiple instance records",
    )
    .await;
    assert_eq!(err["target"], format!("{uuid} at {ROOT}/{RIGHT}"));
    assert_eq!(
        err["candidates"],
        json!([
            "project 'channels': R2 unit 1",
            "project 'other': R1 unit 1"
        ])
    );
    assert!(reports.captured().is_empty());
}

#[test]
fn stacked_pin_numbers_keep_their_sheet_and_require_every_exported_node() {
    // J2 GND in pin_net_names_kicad10.README.md, plus a prefixed range.
    let key = |number: &str| ("J2".to_owned(), number.to_owned());
    let saved =
        |number: &str| super::PinPaths::from([(key(number), [format!("{ROOT}/{LEFT}")].into())]);
    for (number, pins) in [
        ("[2,5,8,11,16]", &["2", "5", "8", "11", "16"][..]),
        ("[A1-A3]", &["A1", "A2", "A3"][..]),
    ] {
        let expected = pins.iter().map(|n| key(n)).collect::<Vec<_>>();
        let paths = super::verified_pin_paths(saved(number), expected.iter().collect()).unwrap();
        for pin in &expected {
            assert_eq!(paths[pin], [format!("{ROOT}/{LEFT}")].into());
        }
        let incomplete = expected[..expected.len() - 1].iter().collect();
        let err = super::verified_pin_paths(saved(number), incomplete).unwrap_err();
        assert!(err.to_string().contains("pin coverage"));
    }
}

#[test]
fn a_pin_drawn_on_multiple_sheets_has_no_unique_path() {
    let key = ("U1".to_string(), "5".to_string());
    let paths = super::PinPaths::from([(
        key.clone(),
        [ROOT.to_owned(), format!("{ROOT}/{GATE}")].into(),
    )]);
    let nets = super::ProjectNets {
        paths,
        nets: Default::default(),
        no_connect: Default::default(),
    };
    assert_eq!(nets.pin(&key).get("sheet_path"), Some(&Value::Null));
}

#[tokio::test]
async fn incomplete_saved_instance_information_blocks_the_export() {
    let dir = tempfile::tempdir().unwrap();
    let root = channels(dir.path());
    let h = handler(dir.path(), "exit 1").await;
    let reports = RecordingCaptureSink::install(&h);
    let directory = dir.path().join("directory.kicad_sch");
    fs::create_dir(&directory).unwrap();
    let error = refused(
        &h,
        &directory,
        "find_single_pin_nets",
        json!({}),
        "invalid_argument",
        "directory",
    )
    .await;
    assert_eq!(error["field"], "schematic");
    let child = dir.path().join("cell.kicad_sch");
    fs::copy(fixture().join("before.xml"), &child).unwrap();
    for (input, message) in [(&root, "expected a (kicad_sch"), (&child, "cell.kicad_sch")] {
        refused(
            &h,
            input,
            "find_single_pin_nets",
            json!({}),
            "malformed_file",
            message,
        )
        .await;
    }
    fs::copy(core_fixture("single_pin_nets_child.kicad_sch"), &child).unwrap();
    refused(
        &h,
        &root,
        "find_single_pin_nets",
        json!({}),
        "plan_blocked",
        "repair instance metadata",
    )
    .await;
    fs::copy(core_fixture("annotate_duplicates.kicad_sch"), &root).unwrap();
    refused(
        &h,
        &root,
        "find_single_pin_nets",
        json!({}),
        "plan_blocked",
        "Annotate",
    )
    .await;
    assert!(reports.captured().is_empty());
}

#[tokio::test]
async fn an_unresolved_power_symbol_can_hide_a_net_name() {
    let (dir, root) = super::super::unresolved_symbol_tests::stale_root();
    for file in ["bank.kicad_sch", "cell.kicad_sch"] {
        fs::copy(
            core_fixture("annotate_nested_hierarchy").join(file),
            dir.path().join(file),
        )
        .unwrap();
    }
    let h = handler(dir.path(), "exit 1").await;
    let reports = RecordingCaptureSink::install(&h);
    refused(
        &h,
        &root,
        "get_component_nets",
        json!({"reference":"R1"}),
        "malformed_file",
        "power:Missing",
    )
    .await;
    assert!(reports.captured().is_empty());
}

#[tokio::test]
async fn unavailable_and_partial_exports_are_not_empty_findings() {
    let dir = tempfile::tempdir().unwrap();
    let root = channels(dir.path());
    for (script, reason) in [
        ("echo 'failed to load' >&2\nexit 3", "failed to load"),
        ("exit 0", "readable XML"),
        ("echo broken > \"$5\"", "Invalid KiCad XML"),
        (
            r#"sed 's/cell.kicad_sch/other.kicad_sch/g' "$dir/before.xml" > "$5""#,
            "every project sheet",
        ),
        (
            r#"sed '/node ref="U1" pin="3"/d' "$dir/before.xml" > "$5""#,
            "pin coverage",
        ),
        (
            r#"sed 's|name="/A"|name="B"|' "$dir/before.xml" > "$5""#,
            "Repeated KiCad net",
        ),
        (
            r#"sed 's|name="/A"|name=""|' "$dir/before.xml" > "$5""#,
            "empty net name",
        ),
    ] {
        let h = handler(dir.path(), script).await;
        let reports = RecordingCaptureSink::install(&h);
        refused(
            &h,
            &root,
            "find_single_pin_nets",
            json!({}),
            "plan_blocked",
            reason,
        )
        .await;
        assert!(reports.captured().is_empty());
    }
    let h = handler(dir.path(), EXPORT).await;
    let reports = RecordingCaptureSink::install(&h);
    fs::remove_file(dir.path().join("export")).unwrap();
    refused(
        &h,
        &root,
        "find_single_pin_nets",
        json!({}),
        "plan_blocked",
        "spawn kicad-cli",
    )
    .await;
    fs::remove_file(dir.path().join("cell.kicad_sch")).unwrap();
    refused(
        &h,
        &root,
        "find_single_pin_nets",
        json!({}),
        "file_not_found",
        "cell.kicad_sch",
    )
    .await;
    let other = tempfile::tempdir().unwrap();
    let (_, child) = native_project(other.path());
    refused(
        &h,
        &child,
        "find_single_pin_nets",
        json!({}),
        "invalid_argument",
        "complex_hierarchy.kicad_sch",
    )
    .await;
    let unlinked = channels(other.path());
    refused(
        &h,
        &unlinked,
        "find_single_pin_nets",
        json!({}),
        "conflict",
        "not linked",
    )
    .await;
    assert!(reports.captured().is_empty());
}

#[tokio::test]
async fn concurrent_save_cannot_mix_old_paths_with_new_connectivity() {
    let save = r#"cp "$dir/changed.kicad_sch" "$dir/gate.kicad_sch""#;
    for (tool, mut args, script, kind) in [
        (
            "get_net_connections",
            json!({"net":"C"}),
            format!("{EXPORT}\n{save}"),
            "conflict",
        ),
        (
            "find_single_pin_nets",
            json!({}),
            format!("{save}\n{EXPORT}"),
            "conflict",
        ),
        (
            "find_single_pin_nets",
            json!({}),
            format!("{EXPORT}\nmv \"$dir/gate.kicad_sch\" \"$dir/removed\""),
            "file_not_found",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = channels(dir.path());
        let h = handler(dir.path(), &script).await;
        let reports = RecordingCaptureSink::install(&h);
        let mut expected = snapshot(dir.path());
        let gate = dir.path().join("gate.kicad_sch");
        if kind == "conflict" {
            expected.insert(gate, fs::read(fixture().join("changed.kicad_sch")).unwrap());
        } else {
            let removed = expected.remove(&gate).unwrap();
            expected.insert(dir.path().join("removed"), removed);
        }
        args["schematic"] = json!(root);
        args["scope"] = json!("project");
        let result = served_call(&h, tool, args).await;
        assert!(result.is_error);
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], kind);
        assert!(body["message"].as_str().unwrap().contains("gate.kicad_sch"));
        assert_eq!(snapshot(dir.path()), expected);
        assert!(reports.captured().is_empty());
    }
}
