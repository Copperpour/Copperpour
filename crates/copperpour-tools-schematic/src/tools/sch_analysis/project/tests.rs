use crate::mcp::handler::McpHandler;
use crate::test_support::{
    RecordingCaptureSink, core_fixture, native_project, ok_json, result_json, served_call,
    write_executable_script,
};
use crate::tools::{ServerConfig, sch_transfer::test_support::snapshot};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const ROOT: &str = "/d75aba11-4ba7-43f8-8329-c7fe6ec33ca1";
pub(super) const LEFT: &str = "3a2d4b9b-b76b-49f8-9e15-440285c11c86";
pub(super) const RIGHT: &str = "09b8c3fb-0c31-4d77-a61a-5516ad6f2489";
pub(super) const GATE: &str = "174cf489-d661-4e4e-a0c7-018635b69417";

pub(super) fn fixture() -> PathBuf {
    core_fixture("project_connectivity_kicad10")
}

pub(super) fn channels(dir: &Path) -> PathBuf {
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
pub(super) const EXPORT: &str = r#"
test "$1 $2 $3 $4 $6 $7" = "sch export netlist --output --format kicadxml"
test "$8" = "$dir/channels.kicad_sch"
if cmp -s "$dir/gate.kicad_sch" "$dir/changed.kicad_sch"; then
    cp "$dir/after.xml" "$5"
else
    cp "$dir/before.xml" "$5"
fi
"#;

pub(super) async fn handler(dir: &Path, script: &str) -> McpHandler {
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
    let sheets = || [format!("{ROOT}/{LEFT}")].into();
    let saved = |number: &str| {
        let placed = super::Placed {
            name: "GND".to_owned(),
            sheets: sheets(),
            pads: [number.to_owned()].into(),
            unmapped: Default::default(),
            on_rail: true,
        };
        super::PinPaths::from([(key(number), placed)])
    };
    for (number, pins) in [
        ("[2,5,8,11,16]", &["2", "5", "8", "11", "16"][..]),
        ("[A1-A3]", &["A1", "A2", "A3"][..]),
    ] {
        let expected = pins.iter().map(|n| key(n)).collect::<Vec<_>>();
        let mut exported = expected.iter().map(|pin| (pin.clone(), 1)).collect();
        let pads = super::verified_pad_pins(saved(number), &exported).unwrap();
        for pin in &expected {
            let drawn = super::DrawnPin {
                name: "GND".to_owned(),
                sheets: sheets(),
                on_rail: true,
            };
            assert_eq!(pads[pin], [(pin.1.clone(), drawn)].into());
        }
        exported.remove(expected.last().unwrap());
        let err = super::verified_pad_pins(saved(number), &exported).unwrap_err();
        assert!(err.to_string().contains("pad coverage"));
    }
}

#[test]
fn a_pin_drawn_on_multiple_sheets_has_no_unique_path() {
    let key = ("U1".to_string(), "5".to_string());
    let sheets = [ROOT.to_owned(), format!("{ROOT}/{GATE}")].into();
    let drawn = super::DrawnPin {
        name: String::new(),
        sheets,
        on_rail: false,
    };
    let pads = super::PadPins::from([(key.clone(), [("5".to_owned(), drawn)].into())]);
    let nets = super::ProjectNets {
        state: super::State::Saved,
        padless: Default::default(),
        parts: Default::default(),
        pads,
        nets: Default::default(),
        no_connect: Default::default(),
        power_pins: Default::default(),
        power_symbols: Default::default(),
    };
    assert_eq!(nets.row(&key, "5").get("sheet_path"), Some(&Value::Null));
}

/// KiCad's own marks have no value, unlike a field of the same name.
#[test]
fn a_part_is_left_out_only_by_kicads_own_marks() {
    let export = fs::read_to_string(fixture().join("before.xml")).unwrap();
    let marks = |property: &str| {
        let sheet = r#"<property name="Sheetname" value="Left"/>"#;
        let export = export.replace(sheet, &format!("{sheet}{property}"));
        let tree = roxmltree::Document::parse(&export).unwrap();
        let parts = super::exported_parts(tree.root_element());
        assert_eq!(parts["U1"].value, "74LVC2G04");
        assert!(!parts["R2"].dnp && !parts["R2"].exclude_from_board);
        (parts["R1"].dnp, parts["R1"].exclude_from_board)
    };
    assert_eq!(marks(""), (false, false));
    assert_eq!(marks(r#"<property name="dnp"/>"#), (true, false));
    assert_eq!(
        marks(r#"<property name="dnp" value="no"/>"#),
        (false, false)
    );
    let excluded = marks(r#"<property name="exclude_from_board"/>"#);
    assert_eq!(excluded, (false, true));
}

#[test]
fn a_pin_is_open_only_when_nothing_else_is_on_its_net() {
    let pad = |number: &str| ("U1".to_owned(), number.to_owned());
    let nets = [
        ("/LONE", vec!["1"]),
        ("/FLAGGED", vec!["2"]),
        ("/FLAGGED_AND_WIRED", vec!["3", "4"]),
        ("unconnected-(U1-NC-Pad5)", vec!["5"]),
        ("unconnected-(U1-NC-Pad6)", vec!["6", "7"]),
    ];
    let pads = nets.iter().flat_map(|(_, numbers)| numbers).map(|number| {
        let drawn = super::DrawnPin {
            name: format!("P{number}"),
            sheets: [ROOT.to_owned()].into(),
            on_rail: false,
        };
        (pad(number), [((*number).to_owned(), drawn)].into())
    });
    let read = super::ProjectNets {
        state: super::State::Saved,
        padless: Default::default(),
        parts: Default::default(),
        pads: pads.collect(),
        nets: nets
            .iter()
            .map(|(net, numbers)| ((*net).to_owned(), numbers.iter().map(|n| pad(n)).collect()))
            .collect(),
        no_connect: ["/FLAGGED".to_owned(), "/FLAGGED_AND_WIRED".to_owned()].into(),
        power_pins: Default::default(),
        power_symbols: Default::default(),
    };
    let parts = read.into_parts();
    let mut pins: Vec<_> = parts["U1"]
        .pins
        .iter()
        .map(|pin| (pin.number.as_str(), pin.name.as_str(), pin.net.as_deref()))
        .collect();
    pins.sort_unstable();
    let shared = Some("unconnected-(U1-NC-Pad6)");
    assert_eq!(
        pins,
        [
            ("1", "P1", Some("/LONE")),
            ("2", "P2", None),
            ("3", "P3", Some("/FLAGGED_AND_WIRED")),
            ("4", "P4", Some("/FLAGGED_AND_WIRED")),
            ("5", "P5", None),
            ("6", "P6", shared),
            ("7", "P7", shared),
        ]
    );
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
            "pad coverage",
        ),
        (
            r#"sed '/node ref="U1" pin="3"/p' "$dir/before.xml" > "$5""#,
            "pad coverage",
        ),
        (
            r#"sed '/node ref="U1" pin="3"/{p;s/pin="3"/pin="99"/;}' "$dir/before.xml" > "$5""#,
            "pad coverage",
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

const PIN_MAP_ROOT: &str = "/0be6c6e0-e61c-422f-a92c-ad136054f11e";

fn pin_map_project(dir: &Path, edit: impl FnOnce(String) -> String) -> PathBuf {
    let fixture = core_fixture("project_pin_map_kicad11");
    let root = dir.join("pin_map.kicad_sch");
    let source = fs::read_to_string(fixture.join("pin_map.kicad_sch")).unwrap();
    fs::write(&root, edit(source)).unwrap();
    fs::copy(fixture.join("pin_map.xml"), dir.join("pin_map.xml")).unwrap();
    root
}

// The pads come from project_pin_map_kicad11/README.md, which KiCad 11.0.0-rc1
// exported; every pin has a label named after its symbol pin.
#[tokio::test]
async fn kicad_11_pin_maps_answer_symbol_pins_and_name_their_pads() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_map_project(dir.path(), |source| source);
    let h = handler(dir.path(), r#"cp "$dir/pin_map.xml" "$5""#).await;
    let cases = [
        ("R1", "1", Some("3")),
        ("R1", "2", Some("4")),
        ("R2", "1", Some("2")),
        ("R2", "2", Some("1")),
        ("R3", "1", None),
        ("R3", "2", None),
        ("R4", "1", None),
        ("R4", "2", None),
        ("R5", "1", Some("2")),
        ("R5", "2", Some("7")),
        ("U1", "1", Some("7")),
        ("U1", "7", Some("1")),
        ("U1", "2", None),
        ("U1", "8", None),
    ];
    for (reference, number, pad) in cases {
        let mut row = json!({"reference":reference, "pin":number, "sheet_path":PIN_MAP_ROOT});
        if let Some(pad) = pad {
            row["pad"] = json!(pad);
        }
        let label = format!("{reference}_P{number}");
        let args = json!({"reference":reference, "pin_number":number});
        let sheet = ok_json(
            &served_call(
                &h,
                "get_pin_net_name",
                json!({"schematic":root, "reference":reference, "pin_number":number}),
            )
            .await,
        );
        assert_eq!(sheet["net"], label, "sheet scope {reference}.{number}");
        let answer = ask(&h, &root, "get_pin_net_name", args).await;
        assert_eq!(answer["net"], format!("/{label}"), "{reference}.{number}");
        assert_eq!(answer["pins"], json!([row.clone()]), "{reference}.{number}");
        let net = ask(&h, &root, "get_net_connections", json!({"net":label})).await;
        assert_eq!(net["pins"], json!([row]), "{reference}.{number}");
    }
    let component = ask(&h, &root, "get_component_nets", json!({"reference":"U1"})).await;
    let rows = component["pins"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for row in rows {
        let label = format!("/U1_P{}", row["pin"].as_str().unwrap());
        assert_eq!(row["net"], label, "{row}");
    }
    let singles = ask(&h, &root, "find_single_pin_nets", json!({})).await;
    assert_eq!(singles["single_pin_net_count"], 18);
    for net in singles["nets"].as_array().unwrap() {
        let row = &net["pins"][0];
        let label = format!(
            "/{}_P{}",
            row["reference"].as_str().unwrap(),
            row["pin"].as_str().unwrap()
        );
        assert_eq!(net["net"], label, "{net}");
    }
}

#[tokio::test]
async fn unknown_or_unresolvable_pin_maps_are_refused() {
    // R2 maps through its footprint, which a text variable now hides.
    const R2: &str = "866b72ca-e753-4963-aec1-c08755e36930";
    let hidden = |source: String| {
        let (head, tail) = source.split_once(R2).unwrap();
        let tail = tail.replacen("Resistor_SMD:R_0402_1005Metric", "${FP}", 1);
        format!("{head}{R2}{tail}")
    };
    let unknown = |source: String| source.replacen("(mode identity)", "(mode sideways)", 1);
    let broken = |source: String| source.replacen("(edit \"2\" \"7\")", "(edit \"2\")", 1);
    let short = |source: String| source.replacen("(entry \"2\" \"4\")", "(entry \"2\")", 1);
    for (edit, kind, reason) in [
        (
            hidden as fn(String) -> String,
            "plan_blocked",
            "text variable",
        ),
        (unknown, "malformed_file", "unknown pin map mode 'sideways'"),
        (broken, "malformed_file", "malformed pin map edit"),
        (short, "malformed_file", "malformed pin map entry"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = pin_map_project(dir.path(), edit);
        let h = handler(dir.path(), r#"cp "$dir/pin_map.xml" "$5""#).await;
        let reports = RecordingCaptureSink::install(&h);
        let args = json!({"reference":"R2", "pin_number":"1"});
        refused(&h, &root, "get_pin_net_name", args, kind, reason).await;
        assert!(reports.captured().is_empty());
    }
}

/// Map both R1 pins to pad 3, as project_pin_map_kicad11/README.md describes.
fn share_pad(source: String) -> String {
    source.replacen("(entry \"2\" \"4\")", "(entry \"2\" \"3\")", 1)
}

#[tokio::test]
async fn kicad_11_pins_sharing_a_pad_each_get_a_row() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_map_project(dir.path(), |source| {
        share_pad(source).replacen("(label \"R1_P2\"", "(label \"R1_P1\"", 1)
    });
    fs::copy(
        core_fixture("project_pin_map_kicad11/shared_pad.xml"),
        dir.path().join("pin_map.xml"),
    )
    .unwrap();
    let h = handler(dir.path(), r#"cp "$dir/pin_map.xml" "$5""#).await;
    let row = |number: &str| json!({"reference":"R1", "pin":number, "sheet_path":PIN_MAP_ROOT, "pad":"3"});
    let rows = json!([row("1"), row("2")]);
    for number in ["1", "2"] {
        for tool in ["get_pin_connections", "get_pin_net_name"] {
            let args = json!({"reference":"R1", "pin_number":number});
            let answer = ask(&h, &root, tool, args).await;
            assert_eq!(answer["net"], "/R1_P1");
            assert_eq!(answer["pin"], number);
            assert_eq!(answer["pad"], "3");
            assert_eq!(answer["pins"], rows);
        }
    }
    let net = ask(&h, &root, "get_net_connections", json!({"net":"R1_P1"})).await;
    assert_eq!(net["pins"], rows);
    // Two pins, though on one pad: a part that leads back to its own net.
    let args = json!({"net":"R1_P1", "through_prefixes":["R"]});
    let traced = ask(&h, &root, "get_net_connections", args).await;
    assert_eq!(traced["net"], "/R1_P1");
    assert_eq!(traced["far_ends_count"], 0);
    assert_eq!(lines(&traced, "stopped_at"), ["/R1_P1 R1 already_reached"]);
    let groups = ask(&h, &root, "get_net_components", json!({"net":"R1_P1"})).await;
    assert_eq!(
        groups["components"],
        json!([{"reference":"R1", "pins":rows}])
    );
    let component = ask(&h, &root, "get_component_nets", json!({"reference":"R1"})).await;
    let pins = component["pins"].as_array().unwrap();
    assert_eq!(pins.len(), 2);
    assert!(pins.iter().all(|pin| pin["net"] == "/R1_P1"));
    // One exported pad, whichever symbol pins reach it.
    let singles = ask(&h, &root, "find_single_pin_nets", json!({})).await;
    assert_eq!(singles["single_pin_net_count"], 17);
    assert_eq!(
        singles["nets"][0],
        json!({"net":"/R1_P1", "pin_count":2, "pins":rows})
    );
}

#[tokio::test]
async fn a_pad_shared_across_nets_blocks_every_query() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_map_project(dir.path(), share_pad);
    // KiCad 11.0.0-rc1 changes only this node when the labels stay apart.
    let script = r#"sed 's|ref="R1" pin="4"|ref="R1" pin="3"|' "$dir/pin_map.xml" > "$5""#;
    let h = handler(dir.path(), script).await;
    let reports = RecordingCaptureSink::install(&h);
    for (tool, args) in [
        (
            "get_pin_connections",
            json!({"reference":"R1","pin_number":"1"}),
        ),
        (
            "get_pin_net_name",
            json!({"reference":"R1","pin_number":"2"}),
        ),
        ("get_component_nets", json!({"reference":"U1"})),
        ("get_net_connections", json!({"net":"R3_P1"})),
        ("get_net_components", json!({"net":"R3_P1"})),
        ("find_single_pin_nets", json!({})),
    ] {
        refused(&h, &root, tool, args, "plan_blocked", "R1.3").await;
    }
    assert!(reports.captured().is_empty());
}

/// The resolved pads of a placed unit in an edited copy of the KiCad 11 fixture.
fn resolved_pads(
    edit: impl FnOnce(String) -> String,
    reference: &str,
    unit: u32,
) -> std::collections::BTreeMap<String, String> {
    use copperpour_sexp::schematic::{find_lib_symbol, symbol_instance};
    let fixture = core_fixture("project_pin_map_kicad11/pin_map.kicad_sch");
    let tree = copperpour_sexp::parse_sexp(&edit(fs::read_to_string(fixture).unwrap())).unwrap();
    let library = tree.find("lib_symbols").unwrap().find_all("symbol");
    let symbols: Vec<_> = tree
        .find_all("symbol")
        .into_iter()
        .map(|node| (node, symbol_instance(node).unwrap()))
        .collect();
    let over = |reference: &str, unit: u32| {
        symbols
            .iter()
            .find(|(_, placed)| placed.reference == reference && placed.unit == unit)
            .map(|(node, placed)| {
                (
                    super::pin_map::Override::of(node).ok().unwrap(),
                    node,
                    placed,
                )
            })
    };
    let unit_one = over(reference, 1).map(|(over, _, _)| over);
    let (own, _, placed) = over(reference, unit).unwrap();
    let lib = find_lib_symbol(&library, placed).unwrap();
    let own = own.delegated(unit_one.as_ref());
    super::pin_map::pin_pads(lib, &placed.footprint, &own)
        .ok()
        .unwrap()
}

#[test]
fn pin_maps_resolve_like_eeschema() {
    let pads = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(pin, pad)| (pin.to_string(), pad.to_string()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let same = |source: String| source;
    assert_eq!(
        resolved_pads(same, "R1", 1),
        pads(&[("1", "3"), ("2", "4")])
    );
    assert_eq!(resolved_pads(same, "R4", 1), pads(&[]));
    assert_eq!(
        resolved_pads(same, "R5", 1),
        pads(&[("1", "2"), ("2", "7")])
    );
    assert_eq!(
        resolved_pads(same, "U1", 2),
        pads(&[("1", "7"), ("7", "1")])
    );
    assert_eq!(resolved_pads(same, "U1", 3), pads(&[]));
    // A named map that is gone falls back to the footprint's map.
    let gone = |source: String| source.replacen("(map \"far\")", "(map \"gone\")", 1);
    assert_eq!(
        resolved_pads(gone, "R1", 1),
        pads(&[("1", "2"), ("2", "1")])
    );
    // A later entry for a pin replaces the earlier one; the first edit wins.
    let entries = |source: String| {
        source
            .replacen(
                "(entry \"2\" \"1\")",
                "(entry \"2\" \"1\")\n(entry \"2\" \"5\")",
                1,
            )
            .replacen(
                "(edit \"2\" \"7\")",
                "(edit \"2\" \"7\")\n(edit \"2\" \"8\")",
                1,
            )
    };
    assert_eq!(
        resolved_pads(entries, "R2", 1),
        pads(&[("1", "2"), ("2", "5")])
    );
    assert_eq!(
        resolved_pads(entries, "R5", 1),
        pads(&[("1", "2"), ("2", "7")])
    );
    // A repeated map name replaces the earlier map.
    let repeated = |source: String| {
        source.replacen(
            "(pin_map \"far\"",
            "(pin_map \"far\"\n(entry \"1\" \"6\"))\n(pin_map \"far\"",
            1,
        )
    };
    assert_eq!(
        resolved_pads(repeated, "R1", 1),
        pads(&[("1", "3"), ("2", "4")])
    );
    // Unit 1 delegating to itself, or a delegating unit 1, is the library default.
    let delegating = |source: String| {
        source.replacen(
            "(mode named_map)\n\t\t\t(map \"alt\")",
            "(mode delegate)",
            1,
        )
    };
    assert_eq!(resolved_pads(delegating, "U1", 1), pads(&[]));
    assert_eq!(resolved_pads(delegating, "U1", 2), pads(&[]));
}

#[test]
fn a_pin_mapped_to_a_stacked_pad_answers_on_each_pad() {
    let placed = super::Placed {
        name: "OUT".to_owned(),
        sheets: [ROOT.to_owned()].into(),
        pads: ["[4,9]".to_owned()].into(),
        unmapped: Default::default(),
        on_rail: false,
    };
    let paths = super::PinPaths::from([(("U1".to_owned(), "4".to_owned()), placed)]);
    let exported = [
        (("U1".to_owned(), "4".to_owned()), 1),
        (("U1".to_owned(), "9".to_owned()), 1),
    ]
    .into();
    let pads = super::verified_pad_pins(paths, &exported).unwrap();
    for pad in exported.keys() {
        let drawn = super::DrawnPin {
            name: "OUT".to_owned(),
            sheets: [ROOT.to_owned()].into(),
            on_rail: false,
        };
        assert_eq!(pads[pad], [("4".to_owned(), drawn)].into());
    }
}

const SERIES: &str = "/eff8ea8b-e072-4460-986b-84d9f7a59661";
const FILTER: &str = "048c129b-9a0d-4602-bbac-a36345c57210";

/// `series_path_kicad10` with KiCad's export of it. Its README draws the net.
async fn series_path(dir: &Path) -> (McpHandler, PathBuf) {
    for file in ["series_path.kicad_sch", "filter.kicad_sch"] {
        let saved = core_fixture("series_path_kicad10").join(file);
        fs::copy(saved, dir.join(file)).unwrap();
    }
    let xml = core_fixture("series_path_kicad10/series_path.xml");
    let h = handler(dir, &format!("cp '{}' \"$5\"", xml.display())).await;
    (h, dir.join("series_path.kicad_sch"))
}

async fn trace(net: &str, prefixes: &[&str]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let (h, root) = series_path(dir.path()).await;
    let args = json!({"net":net, "through_prefixes":prefixes});
    ask(&h, &root, "get_net_connections", args).await
}

/// A far end as `PIN NET THROUGH`, a stop as `NET THROUGH REASON`.
fn lines(answer: &Value, list: &str) -> Vec<String> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let rows = answer[list].as_array().unwrap().iter();
    rows.map(|row| {
        let parts: Vec<_> = row["through"]
            .as_array()
            .unwrap()
            .iter()
            .map(text)
            .collect();
        let (net, through) = (text(&row["net"]), parts.join(","));
        match list {
            "far_ends" => format!(
                "{}.{} {net} {through}",
                text(&row["reference"]),
                text(&row["pin"])
            ),
            _ => format!("{net} {through} {}", text(&row["reason"])),
        }
    })
    .collect()
}

#[tokio::test]
async fn a_path_runs_through_fitted_two_pin_parts_and_says_where_it_stops() {
    let dir = tempfile::tempdir().unwrap();
    let (h, root) = series_path(dir.path()).await;
    let net = ask(&h, &root, "get_net_connections", json!({"net":"/IN"})).await;
    // RN1 is listed too, and has eight pins.
    let args = json!({"net":"/IN", "through_prefixes":["R", "FB", "RN"]});
    let traced = ask(&h, &root, "get_net_connections", args).await;
    assert_eq!(traced["pins"], net["pins"]);
    assert_eq!(
        traced["far_ends"][5],
        json!({
            "reference":"U1", "pin":"1", "sheet_path":format!("{SERIES}/{FILTER}"),
            "net":"/Filter/FILTERED", "through":["R1", "FB1"]
        })
    );
    assert_eq!(
        lines(&traced, "far_ends"),
        [
            "C1.2 /MID R1",
            "C2.1 /Filter/FILTERED R1,FB1",
            "R4.1 /Filter/FILTERED R1,FB1",
            "R6.1 /Filter/FILTERED R1,FB1",
            "RN1.1 /Filter/FILTERED R1,FB1",
            "U1.1 /Filter/FILTERED R1,FB1",
        ]
    );
    assert_eq!(
        lines(&traced, "stopped_at"),
        [
            "SYS R2 power_symbol",
            "/VRAW R8 power_symbol",
            "/Filter/VIO R1,FB1,R3 power_pin",
            "+5V/A R1,FB1,R7 power_symbol",
            "unconnected-(R9-Pad2) R1,FB1,R9 open",
        ]
    );
}

/// C1 and R1 are in parallel. GND has a power symbol and a power input.
#[tokio::test]
async fn stops_are_nearest_first_and_a_parallel_part_is_one() {
    let traced = trace("/Filter/FILTERED", &["R", "C", "FB"]).await;
    assert_eq!(lines(&traced, "far_ends"), ["J1.1 /IN FB1,C1"]);
    assert_eq!(
        lines(&traced, "stopped_at"),
        [
            "GND C2 power_symbol",
            "/Filter/VIO R3 power_pin",
            "+5V/A R7 power_symbol",
            "unconnected-(R9-Pad2) R9 open",
            "/IN FB1,R1 already_reached",
            "SYS FB1,C1,R2 power_symbol",
            "/VRAW FB1,C1,R8 power_symbol",
        ]
    );
}

/// R50 and C3, in series, are in parallel with R5: R50 leads on to C3.
#[tokio::test]
async fn a_net_in_a_loop_is_no_open_end() {
    let traced = trace("/Filter/DRIVE", &["R", "C"]).await;
    assert_eq!(lines(&traced, "far_ends"), ["J1.3 OUT R5"]);
    assert_eq!(
        lines(&traced, "stopped_at"),
        [
            "/Filter/LEAD R50 already_reached",
            "/Filter/LEAD R5,C3 already_reached",
        ]
    );
}

#[tokio::test]
async fn a_power_output_is_a_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (_, root) = series_path(dir.path()).await;
    let xml = core_fixture("series_path_kicad10/series_path.xml");
    let script = format!("sed 's/power_in/power_out/' '{}' > \"$5\"", xml.display());
    let h = handler(dir.path(), &script).await;
    let args = json!({"net":"/Filter/FILTERED", "through_prefixes":["R"]});
    let traced = ask(&h, &root, "get_net_connections", args).await;
    assert_eq!(lines(&traced, "stopped_at")[0], "/Filter/VIO R3 power_pin");
}

#[tokio::test]
async fn a_power_net_the_caller_names_is_walked_from() {
    let traced = trace("SYS", &["R"]).await;
    assert_eq!(
        lines(&traced, "far_ends"),
        [
            "C1.1 /IN R2",
            "J1.1 /IN R2",
            "C1.2 /MID R2,R1",
            "FB1.1 /MID R2,R1",
        ]
    );
    assert_eq!(lines(&traced, "stopped_at"), ["/VRAW R2,R8 power_symbol"]);
}

/// The global VRAW is not the `/VRAW` that holds the `PWR_FLAG`, and a global
/// label alone is no supply.
#[tokio::test]
async fn a_global_label_is_a_signal_and_a_prefix_is_matched_whole() {
    for (prefixes, far_ends) in [
        (
            &["R"][..],
            [
                "RT1.1 /Filter/DRIVE R5",
                "U1.6 /Filter/DRIVE R5",
                "C3.1 /Filter/LEAD R5,R50",
            ],
        ),
        (
            &["R", "RT"],
            [
                "U1.6 /Filter/DRIVE R5",
                "C3.1 /Filter/LEAD R5,R50",
                "TP4.1 VRAW R5,RT1",
            ],
        ),
    ] {
        let traced = trace("OUT", prefixes).await;
        assert_eq!(lines(&traced, "far_ends"), far_ends);
        assert_eq!(traced["stopped_at_count"], 0);
    }
}

#[tokio::test]
async fn the_limit_cuts_each_list_and_counts_it_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (h, root) = series_path(dir.path()).await;
    for limit in [5, 0] {
        let args = json!({"net":"/IN", "through_prefixes":["R", "FB"], "limit":limit});
        let cut = ask(&h, &root, "get_net_connections", args).await;
        assert_eq!(lines(&cut, "far_ends").len(), limit);
        assert_eq!(lines(&cut, "stopped_at").len(), limit);
        assert_eq!(cut["far_ends_count"], 6);
        assert_eq!(cut["far_ends_truncated"], true);
        assert_eq!(cut["stopped_at_count"], 5);
        assert_eq!(cut["stopped_at_truncated"], limit < 5);
        assert_eq!(cut["pins"].as_array().unwrap().len(), 5);
    }
}

#[tokio::test]
async fn a_trace_that_cannot_answer_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (h, root) = series_path(dir.path()).await;
    for (args, field, reason) in [
        (
            json!({"net":"IN", "scope":"sheet", "through_prefixes":["R"]}),
            "through_prefixes",
            "applies only with scope \"project\"",
        ),
        (
            json!({"net":"/IN", "limit":5}),
            "limit",
            "applies only with through_prefixes",
        ),
        // A whole reference is no prefix: R1 would read as R1, R10 to R19.
        (
            json!({"net":"/IN", "through_prefixes":["R", "R1", "L"]}),
            "through_prefixes",
            "no part has the prefix R1, L; the project's are C, FB, J, R, RN, RT, TP, U",
        ),
    ] {
        let tool = "get_net_connections";
        let err = refused(&h, &root, tool, args, "invalid_argument", reason).await;
        assert_eq!(err["field"], field);
    }
}
