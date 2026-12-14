use super::*;
use crate::mcp::handler::McpHandler;
use crate::tools::{cli, ServerConfig};
use copperpour_sexp::read_consistent;
use std::path::{Path, PathBuf};

const ROOT: &str = "/3739b6a5-020c-434f-b147-58f1f845430d";
const PARENT_ENABLE_LABEL: &str = "3d483ff4-a983-4887-8f7f-56f8a12a3c19";
const CUT: [&str; 2] = [
    "9950931f-cbec-4f56-84ca-8c01ffe2199c",
    "dc24d1a7-6952-4f1f-8471-aeaceb18c248",
];
const PARTS: [(&str, &str); 5] = [
    ("R1", "7d78f64c-28f2-4b70-baf6-2b2df536df02"),
    ("R2", "f952f0e5-2eb7-4045-907c-16e181d0bef1"),
    ("C1", "911a975a-d1e0-4801-8b19-4c9a625cf241"),
    ("D1", "c7e82aba-091c-4ff4-ad77-45b65e32370a"),
    ("Q1", "40c95353-c620-402e-883d-6decbffe3efb"),
];
const MOVED_MARKS: [&str; 9] = [
    "12c755d4-a823-4ac2-94b5-184fb8867c3c", // +5V
    "93a0d361-aa73-4c28-8084-b63d1479d6e0", // C1 GND
    "6b1dafe8-086f-4d8d-833a-ce1de942aa46", // Q1 GND
    "79460db5-ce8b-48fc-a6dc-04abdb91d4ee", // LED_K
    "03bc8cb1-d02a-40db-9ca0-920489ff2ca8",
    "42479cf7-b378-4678-943a-631dedd045bc",
    "6d54869b-1d3e-476c-975e-25f190ebf341",
    "977450e1-d3ad-478b-a608-20fd2f89f3a0",
    "d4a13c8c-54bb-4ce8-a973-8bef0e0171e1",
];

struct Fixture {
    dir: tempfile::TempDir,
    parent: PathBuf,
    child: PathBuf,
    sheet_uuid: String,
    args: Value,
}

async fn handler(cli: &str) -> McpHandler {
    crate::test_handler(ServerConfig {
        kicad_cli: cli.into(),
        ipc_address: String::new(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn call(handler: &McpHandler, name: &str, args: &Value) -> (bool, Value) {
    let response = handler
        .handle_message(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":name,"arguments":args}}))
        .await
        .unwrap()
        .result
        .unwrap();
    let text = response["content"][0]["text"].as_str().unwrap();
    let body = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
    (response["isError"] == true, body)
}

async fn success(handler: &McpHandler, name: &str, args: &Value) -> Value {
    let (error, body) = call(handler, name, args).await;
    assert!(!error, "{name}: {body:#}");
    body
}

impl Fixture {
    async fn new(handler: &McpHandler, board: bool) -> Self {
        let fixtures = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
            .join("tests/fixtures/sheet_split_kicad10");
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("split.kicad_sch");
        let child = dir.path().join("led.kicad_sch");
        for path in [&parent, &parent.with_extension("kicad_pro")] {
            std::fs::copy(fixtures.join("split").join(path.file_name().unwrap()), path).unwrap();
        }
        success(
            handler,
            "add_hierarchical_sheet",
            &json!({
                "schematic":parent, "sheet_file":"led.kicad_sch", "sheet_name":"LED",
                "x":160.02,"y":76.2,"width":25.4,"height":17.78,
            }),
        )
        .await;
        success(
            handler,
            "set_schematic_page",
            &json!({"schematic":child,"size":"A5"}),
        )
        .await;
        if board {
            std::fs::copy(
                fixtures.join("split_populated.kicad_pcb"),
                parent.with_extension("kicad_pcb"),
            )
            .unwrap();
        }
        let tree = parse_sexp(&read_consistent(&parent).unwrap()).unwrap();
        let sheet_uuid = tree
            .find("sheet")
            .unwrap()
            .find_str("uuid")
            .unwrap()
            .to_owned();
        let objects: Vec<_> = PARTS
            .iter()
            .map(|(_, uuid)| *uuid)
            .chain(MOVED_MARKS)
            .collect();
        let args = json!({
            "schematic":parent,
            "source_sheet_instance":ROOT,
            "destination_sheet_instance":format!("{ROOT}/{sheet_uuid}"),
            "object_uuids":objects,
            "offset_x_mm":-101.6,
            "offset_y_mm":-25.4,
            "boundary":{
                "cut_wire_uuids":CUT,
                "keep_global_names":["+5V","GND"],
                "ports":[{
                    "name":"LED_EN","shape":"input","parent_side":"left","child_label_rotation":0,
                    "parent_route_mm":[[152.4,81.28],[160.02,81.28]],
                    "child_route_mm":[[60.96,58.42],[58.42,58.42],[58.42,55.88],[55.88,55.88],[55.88,53.34]],
                }]
            }
        });
        Self {
            dir,
            parent,
            child,
            sheet_uuid,
            args,
        }
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        std::fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.path(), std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    fn candidate(&self, args: &Value) -> Result<super::super::Plan> {
        let request = Request::from_args(args, OPERATION).unwrap();
        let boundary = Boundary::from_args(args).unwrap();
        super::super::Plan::prepare_transfer(&request, Some(&boundary))
    }

    fn assert_unchanged(&self, before: &BTreeMap<PathBuf, Vec<u8>>) {
        let after = self.snapshot();
        assert!(
            after.keys().eq(before.keys()),
            "project directory entries changed"
        );
        for (path, bytes) in after {
            assert!(bytes == before[&path], "{} changed", path.display());
        }
    }
}

/// Sheets KiCad saved on Windows: the split writes the parent and the child
/// in CRLF, the moved blocks, library symbols, sheet pin and routes included
/// (#1513).
#[tokio::test]
async fn sheet_split_keeps_crlf_sheets_crlf() {
    use crate::test_support::{breaks_other_than_crlf, crlf};
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    for path in [&fixture.parent, &fixture.child] {
        std::fs::write(path, crlf(&std::fs::read_to_string(path).unwrap())).unwrap();
    }
    let plan = fixture.candidate(&fixture.args).unwrap();
    let changed = split_documents(&plan);
    assert_eq!(changed.len(), 2, "the parent and the child");
    for (path, after) in changed {
        assert_eq!(breaks_other_than_crlf(after), 0, "{}", path.display());
    }
}

/// A CRLF parent and the LF child the tools created: the blocks moved out of
/// the parent take the child's LF, so neither file is left mixed (#1513).
#[tokio::test]
async fn sheet_split_writes_moved_blocks_in_the_childs_line_ending() {
    use crate::test_support::{breaks_other_than_crlf, crlf};
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    let child_before = std::fs::read_to_string(&fixture.child).unwrap();
    assert!(!child_before.contains('\r'), "the created child is LF");
    let parent = crlf(&std::fs::read_to_string(&fixture.parent).unwrap());
    std::fs::write(&fixture.parent, parent).unwrap();
    let plan = fixture.candidate(&fixture.args).unwrap();
    let changed = split_documents(&plan);
    assert_eq!(changed.len(), 2, "the parent and the child");
    for (path, after) in changed {
        if path.file_name() == fixture.child.file_name() {
            assert!(!after.contains('\r'), "{after:?}");
        } else {
            assert_eq!(breaks_other_than_crlf(after), 0, "{}", path.display());
        }
    }
}

/// The documents a split plan changes, with their text after it.
fn split_documents(plan: &super::super::Plan) -> Vec<(&PathBuf, &str)> {
    plan.documents
        .iter()
        .filter(|(_, document)| document.after != document.before)
        .map(|(path, document)| (path, document.after.as_str()))
        .collect()
}

#[tokio::test]
async fn sheet_split_requires_a_reviewable_boundary_and_leaves_refusals_untouched() {
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    let before = fixture.snapshot();
    fixture.candidate(&fixture.args).unwrap();
    let parent_route = Some("boundary.ports[0].parent_route_mm");
    let child_route = Some("boundary.ports[0].child_route_mm");
    for (path, replacement, expected, field) in [
        (
            "/boundary/keep_global_names",
            json!(["+5V"]),
            "Explicitly confirm",
            None,
        ),
        (
            "/boundary/ports",
            json!([]),
            r#"one reviewed port for every boundary signal; missing ["LED_EN"]"#,
            None,
        ),
        (
            "/object_uuids",
            json!([MOVED_MARKS[4]]),
            "Select at least one placed part",
            None,
        ),
        (
            "/boundary/ports/0/name",
            json!("DATA[0..7]"),
            "Bus membership is not supported",
            Some("boundary.ports[0].name"),
        ),
        (
            "/boundary/ports/0/parent_route_mm",
            json!([[150.0, 81.28], [160.02, 81.28]]),
            "must start at a saved pin or wire end",
            None,
        ),
        (
            "/boundary/ports/0/parent_route_mm",
            json!([[152.4, 83.82], [160.02, 83.82]]),
            "no retained pin or wire end after transfer",
            None,
        ),
        (
            "/boundary/ports/0/child_route_mm",
            json!([[50.8, 55.88], [48.26, 55.88]]),
            "no retained pin or wire end after transfer",
            None,
        ),
        (
            "/boundary/ports/0/child_route_mm/0",
            json!([68.58, 58.42]),
            "same original boundary signal",
            None,
        ),
        (
            "/boundary/ports/0/parent_side",
            json!("bottom"),
            "not on the 'bottom' edge",
            Some("boundary.ports[0].parent_route_mm[1]"),
        ),
        (
            "/boundary/ports/0/parent_route_mm/1",
            json!([160.02, 80.0]),
            "horizontal or vertical",
            parent_route,
        ),
        (
            "/boundary/ports/0/parent_route_mm",
            json!([[152.4, 81.28], [152.4, 81.28], [160.02, 81.28]]),
            "nonzero horizontal or vertical",
            parent_route,
        ),
        (
            "/boundary/ports/0/parent_route_mm",
            json!([[152.4, 81.28], [160.02, 100000.1]]),
            "coordinates must be finite",
            parent_route,
        ),
        (
            "/boundary/ports/0/child_route_mm",
            json!([[-100000.1, 58.42], [55.88, 58.42]]),
            "coordinates must be finite",
            child_route,
        ),
        (
            "/boundary/cut_wire_uuids/0",
            json!("1879c6dd-7cc9-485e-bd2d-1d31b1d0b813"),
            "not an unselected crossing wire",
            Some("boundary.cut_wire_uuids"),
        ),
    ] {
        let mut args = fixture.args.clone();
        *args.pointer_mut(path).unwrap() = replacement;
        let (error, body) = call(&h, OPERATION, &args).await;
        assert!(
            error && body["message"].as_str().unwrap().contains(expected),
            "{path}: {body:#}"
        );
        match field {
            Some(field) => assert_eq!(body["error"]["field"], field, "{body:#}"),
            None => assert_eq!(body["error"]["operation"], OPERATION, "{body:#}"),
        }
        fixture.assert_unchanged(&before);
    }
    let port = &fixture.args["boundary"]["ports"][0];
    for (second, expected) in [
        (port.clone(), "more than one port uses the sheet pin name"),
        (
            {
                let mut other = port.clone();
                other["name"] = json!("EN");
                other
            },
            "has more than one port",
        ),
    ] {
        let mut args = fixture.args.clone();
        args["boundary"]["ports"] = json!([port, second]);
        let (error, body) = call(&h, OPERATION, &args).await;
        assert!(
            error && body["message"].as_str().unwrap().contains(expected),
            "{body:#}"
        );
        fixture.assert_unchanged(&before);
    }
    let mut args = fixture.args.clone();
    args["object_uuids"]
        .as_array_mut()
        .unwrap()
        .push(json!(CUT[0]));
    let (error, body) = call(&h, OPERATION, &args).await;
    assert!(
        error
            && body["message"]
                .to_string()
                .contains("not an unselected crossing wire"),
        "{body:#}"
    );
    fixture.assert_unchanged(&before);
    let (error, result) = call(&h, OPERATION, &fixture.args).await;
    assert!(
        error
            && result["message"]
                .to_string()
                .contains("kicad-cli is required"),
        "{result:#}"
    );
    fixture.assert_unchanged(&before);

    // A refusal from the shared planner analysis names this tool as well.
    success(
        &h,
        "add_schematic_net_label",
        &json!({"schematic":fixture.parent,"net":"DATA[0..7]","x":25.4,"y":25.4}),
    )
    .await;
    let before = fixture.snapshot();
    let (error, body) = call(&h, OPERATION, &fixture.args).await;
    assert!(
        error && body["message"].as_str().unwrap().contains("Bus membership"),
        "{body:#}"
    );
    assert_eq!(body["error"]["operation"], OPERATION, "{body:#}");
    fixture.assert_unchanged(&before);
}

#[tokio::test]
async fn sheet_split_refuses_to_duplicate_existing_parent_or_child_interface() {
    let h = handler("").await;
    for parent_side in [true, false] {
        let fixture = Fixture::new(&h, false).await;
        if parent_side {
            success(
                &h,
                "add_sheet_pin",
                &json!({
                    "schematic":fixture.parent, "sheet_name":"LED", "pin_name":"LED_EN",
                    "pin_type":"input", "side":"left", "x":160.02, "y":88.9,
                }),
            )
            .await;
        } else {
            success(
                &h,
                "add_schematic_net_label",
                &json!({
                    "schematic":fixture.child, "net":"LED_EN", "label_type":"hierarchical_label",
                    "shape":"input", "x":40.64, "y":45.72, "rotation":0,
                }),
            )
            .await;
        }
        let before = fixture.snapshot();
        let (error, body) = call(&h, OPERATION, &fixture.args).await;
        assert!(
            error
                && body["message"]
                    .to_string()
                    .contains("Child already has a port named"),
            "{body:#}"
        );
        fixture.assert_unchanged(&before);
    }
}

#[tokio::test]
async fn sheet_split_refuses_a_grandchild_as_the_destination() {
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    success(&h, "add_hierarchical_sheet", &json!({
        "schematic":fixture.child, "sheet_file":"grandchild.kicad_sch", "sheet_name":"Grandchild",
    })).await;
    let child = parse_sexp(&read_consistent(&fixture.child).unwrap()).unwrap();
    let grandchild_uuid = child.find("sheet").unwrap().find_str("uuid").unwrap();
    let mut args = fixture.args.clone();
    args["destination_sheet_instance"] =
        json!(format!("{ROOT}/{}/{grandchild_uuid}", fixture.sheet_uuid));
    let before = fixture.snapshot();
    let (error, body) = call(&h, OPERATION, &args).await;
    assert!(
        error && body["message"].as_str().unwrap().contains("direct child"),
        "{body:#}"
    );
    fixture.assert_unchanged(&before);
}

#[tokio::test]
async fn sheet_split_refuses_to_delete_a_group_member() {
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    success(
        &h,
        "batch_add_wire",
        &json!({"schematic":fixture.parent,"wires":[
            {"x1":152.4,"y1":83.82,"x2":149.86,"y2":83.82},
        ]}),
    )
    .await;
    let before = fixture.snapshot();
    let source = read_consistent(&fixture.parent).unwrap();
    let tree = parse_sexp(&source).unwrap();
    let junction = tree
        .find_all("junction")
        .into_iter()
        .find(|dot| {
            let at = dot.find("at").unwrap();
            at.get_f64(1) == Some(152.4) && at.get_f64(2) == Some(83.82)
        })
        .unwrap()
        .find_str("uuid")
        .unwrap();
    let request = Request::from_args(&fixture.args, OPERATION).unwrap();
    let boundary = Boundary::from_args(&fixture.args).unwrap();
    let selected = request.object_uuids.iter().cloned().collect();
    let baseline = StagedBoundary::cut(&boundary, &request, &source, &tree, &selected).unwrap();
    assert_eq!(baseline.removed_junctions, [junction]);

    for member in [CUT[0], junction] {
        // The current public tools cannot create native schematic groups.
        // Exercise the guard on the fixture tree in memory.
        let mut grouped = tree.clone();
        let SexpNode::List(nodes) = &mut grouped else {
            unreachable!()
        };
        nodes.push(parse_sexp(&format!("(group (members \"{member}\"))")).unwrap());
        let error = StagedBoundary::cut(&boundary, &request, &source, &grouped, &selected)
            .err()
            .expect("group member must be retained");
        assert!(
            error.to_string().contains("would remove a grouped item"),
            "{error:#}"
        );
    }
    fixture.assert_unchanged(&before);
}

async fn name_only_fixture(h: &McpHandler) -> (Fixture, Value, String) {
    let fixture = Fixture::new(h, false).await;
    success(
        h,
        "batch_delete_schematic_wire",
        &json!({
            "schematic":fixture.parent, "uuids":CUT,
        }),
    )
    .await;
    success(
        h,
        "move_schematic_label",
        &json!({
            "schematic":fixture.parent, "uuid":PARENT_ENABLE_LABEL,
            "x":152.4,"y":81.28,
        }),
    )
    .await;
    success(
        h,
        "add_schematic_net_label",
        &json!({
            "schematic":fixture.parent, "net":"LED_EN", "x":162.56, "y":83.82,
        }),
    )
    .await;
    let parent = parse_sexp(&read_consistent(&fixture.parent).unwrap()).unwrap();
    let moving_label = parent
        .find_all("label")
        .into_iter()
        .find(|label| {
            copperpour_sexp::schematic::parse_at(label)
                .is_some_and(|(x, y, _)| (x, y) == (162.56, 83.82))
        })
        .unwrap()
        .find_str("uuid")
        .unwrap()
        .to_owned();
    let mut args = fixture.args.clone();
    args["boundary"]["cut_wire_uuids"] = json!([]);
    args["object_uuids"]
        .as_array_mut()
        .unwrap()
        .push(json!(moving_label));
    (fixture, args, moving_label)
}

#[tokio::test]
async fn sheet_split_bridges_a_name_only_boundary_without_widening_scope() {
    let h = handler("").await;
    let (fixture, args, moving_label) = name_only_fixture(&h).await;
    let before = fixture.snapshot();
    let plan = fixture.candidate(&args).unwrap();
    let child = parse_sexp(&plan.documents[&fixture.child.canonicalize().unwrap()].after).unwrap();
    assert_eq!(child.find_all("global_label").len(), 0);
    assert_eq!(
        objects(&child, "label")[moving_label.as_str()]
            .get(1)
            .and_then(SexpNode::as_str),
        Some("LED_EN")
    );
    assert_eq!(
        child
            .find("hierarchical_label")
            .unwrap()
            .get(1)
            .and_then(SexpNode::as_str),
        Some("LED_EN")
    );
    fixture.assert_unchanged(&before);
}

#[tokio::test]
#[ignore = "requires native KiCad CLI"]
async fn sheet_split_native_preserves_a_name_only_boundary() {
    let cli = std::env::var("COPPERPOUR_TEST_KICAD_CLI").expect("configure KiCad CLI");
    let h = handler(&cli).await;
    let (fixture, mut args, _) = name_only_fixture(&h).await;
    let before = native_snapshot(&fixture, &cli).await;
    let preview = success(&h, OPERATION, &args).await;
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = preview["plan_revision"].clone();
    success(&h, OPERATION, &args).await;
    let after = native_snapshot(&fixture, &cli).await;
    assert!(after.keys().eq(before.keys()));
    assert_eq!(
        after.iter().find(|(_, name)| *name == "/LED_EN"),
        before.iter().find(|(_, name)| *name == "/LED_EN")
    );
}

#[tokio::test]
async fn sheet_split_checks_the_designers_port_name_instead_of_the_advice() {
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    success(
        &h,
        "delete_schematic_net_label",
        &json!({
            "schematic":fixture.parent,"net":"LED_EN","x":139.7,"y":81.28,
        }),
    )
    .await;
    success(
        &h,
        "rename_schematic_net_label",
        &json!({
            "schematic":fixture.parent,"uuid":MOVED_MARKS[3],"new_name":"QA",
        }),
    )
    .await;
    let before = fixture.snapshot();
    let plan = fixture.candidate(&fixture.args).unwrap();
    assert_eq!(plan.report["boundary"]["ports"][0]["name"], "LED_EN");
    // With its label gone, a missing port is named by a block pin.
    let mut args = fixture.args.clone();
    args["boundary"]["ports"] = json!([]);
    let (error, body) = call(&h, OPERATION, &args).await;
    assert!(
        error
            && body["message"]
                .as_str()
                .unwrap()
                .contains(r#"missing ["R1 pin 1"]"#),
        "{body:#}"
    );
    let mut args = fixture.args.clone();
    args["boundary"]["ports"][0]["name"] = json!("QA");
    let (error, refusal) = call(&h, OPERATION, &args).await;
    assert!(
        error
            && refusal["message"]
                .to_string()
                .contains("matches a different net"),
        "{refusal:#}"
    );
    fixture.assert_unchanged(&before);
}

#[tokio::test]
async fn sheet_split_does_not_dot_a_nearby_unrelated_wire_t() {
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    success(
        &h,
        "batch_add_wire",
        &json!({
            "schematic":fixture.child,"wires":[
                {"x1":101.6,"y1":88.9,"x2":114.3,"y2":88.9},
                {"x1":107.95,"y1":82.55,"x2":107.95,"y2":88.9},
            ],
        }),
    )
    .await;
    let child = parse_sexp(&read_consistent(&fixture.child).unwrap()).unwrap();
    let dot = child.find("junction").unwrap().find_str("uuid").unwrap();
    success(
        &h,
        "batch_delete",
        &json!({"schematic":fixture.child,"uuids":[dot]}),
    )
    .await;
    let before = fixture.snapshot();
    let mut args = fixture.args.clone();
    args["boundary"]["ports"][0]["child_route_mm"] =
        json!([[60.96, 58.42], [60.96, 88.904], [110.49, 88.904]]);
    let plan = fixture.candidate(&args).unwrap();
    let child = parse_sexp(&plan.documents[&fixture.child.canonicalize().unwrap()].after).unwrap();
    assert!(
        child.find_all("junction").is_empty(),
        "{:?}",
        child.find_all("junction")
    );
    fixture.assert_unchanged(&before);
}

#[tokio::test]
async fn sheet_split_reports_foreign_join_before_native_verification() {
    let h = handler("").await;
    let fixture = Fixture::new(&h, false).await;
    let before = fixture.snapshot();
    for (side, route, joined) in [
        (
            "parent_route_mm",
            json!([
                [152.4, 81.28],
                [106.68, 81.28],
                [106.68, 96.52],
                [154.94, 96.52],
                [154.94, 81.28],
                [160.02, 81.28]
            ]),
            "#PWR07",
        ),
        (
            "child_route_mm",
            json!([[60.96, 58.42], [68.58, 58.42], [68.58, 53.34]]),
            "R1 pin 2",
        ),
    ] {
        let mut args = fixture.args.clone();
        args["boundary"]["ports"][0][side] = route;
        let (error, body) = call(&h, OPERATION, &args).await;
        let message = body["message"].as_str().unwrap();
        assert!(
            error && message.contains("Foreign join") && message.contains(joined),
            "{body:#}"
        );
        fixture.assert_unchanged(&before);
    }
}

#[tokio::test]
async fn sheet_split_refuses_to_join_a_foreign_wire_at_the_route_anchor() {
    let h = handler("").await;
    let (fixture, args, _) = name_only_fixture(&h).await;
    // Keep the label away from the crossing so it doesn't itself join the
    // two wires before the route inserts a junction.
    success(
        &h,
        "move_schematic_label",
        &json!({
            "schematic":fixture.parent,"uuid":PARENT_ENABLE_LABEL,"x":139.7,"y":81.28,
        }),
    )
    .await;
    success(
        &h,
        "batch_add_wire",
        &json!({"schematic":fixture.parent,"wires":[
            {"x1":152.4,"y1":78.74,"x2":152.4,"y2":82.55},
        ]}),
    )
    .await;
    success(
        &h,
        "add_schematic_net_label",
        &json!({"schematic":fixture.parent,"net":"FOREIGN","x":152.4,"y":82.55}),
    )
    .await;
    let tree = parse_sexp(&read_consistent(&fixture.parent).unwrap()).unwrap();
    let dot = tree
        .find_all("junction")
        .into_iter()
        .find(|dot| {
            let at = dot.find("at").unwrap();
            at.get_f64(1) == Some(152.4) && at.get_f64(2) == Some(81.28)
        })
        .unwrap();
    success(
        &h,
        "batch_delete",
        &json!({"schematic":fixture.parent,"uuids":[dot.find_str("uuid").unwrap()]}),
    )
    .await;
    let before = fixture.snapshot();
    let (error, body) = call(&h, OPERATION, &args).await;
    let message = body["message"].as_str().unwrap();
    assert!(
        error && message.contains("Foreign join") && message.contains("label FOREIGN"),
        "{body:#}"
    );
    fixture.assert_unchanged(&before);
}

#[cfg(unix)]
fn controlled_cli(fixture: &Fixture, controls: &Path) -> PathBuf {
    let stamps = PARTS
        .iter()
        .chain(&[("U1", "b399cbba-208c-4844-abc8-7132d15d959e")])
        .map(|(r, id)| format!("<comp ref=\"{r}\"><tstamps>{id}</tstamps></comp>"))
        .collect::<String>();
    let child = &fixture.sheet_uuid;
    let cut = CUT[0];
    let erc = json!({"sheets":[
        {"uuid_path":ROOT,"violations":[]},
        {"uuid_path":format!("{ROOT}/{child}"),"violations":[]},
    ]});
    let script = format!(
        r#"#!/bin/sh
set -eu
control=$(dirname "$0")
printf '%s\n' "$2" >> "$control/invocations"
if [ "$2" = erc ]; then
    cat > "$4" <<'ERC'
{erc}
ERC
    exit
fi

root=$8
child=$(dirname "$root")/led.kicad_sch
led_en='<node ref="U1" pin="15"/><node ref="R1" pin="1"/>'
rail='+5V'
if grep -q hierarchical_label "$child"; then
    ! grep -q '{cut}' "$root" || exit 2
    if [ -e "$control/fail-final" ]; then
        led_en='<node ref="U1" pin="15"/>'
    fi
    if [ -e "$control/rename-finished-global" ]; then
        rail='/LED/+5V'
    fi
else
    grep -q '{cut}' "$root" || exit 3
    if [ -e "$control/rename-original-global" ]; then
        rail='/+5V'
    fi
fi
cat > "$5" <<NETS
<export><design>
<sheet tstamps="/"><title_block><source>split.kicad_sch</source></title_block></sheet>
<sheet tstamps="/{child}/"><title_block><source>led.kicad_sch</source></title_block></sheet>
</design><components>{stamps}</components><nets>
<net name="/LED_EN" class="Default">$led_en</net>
<net name="$rail" class="Default"><node ref="C1" pin="1"/><node ref="R2" pin="1"/></net>
<net name="GND" class="Default"><node ref="C1" pin="2"/><node ref="Q1" pin="3"/></net>
</nets></export>
NETS
"#,
    );
    cli::test_support::write_script(controls, "split-controlled-cli", &script, "")
}

#[cfg(unix)]
#[tokio::test]
async fn sheet_split_requires_kicad_to_confirm_the_approved_global_binding() {
    let setup = handler("").await;
    let fixture = Fixture::new(&setup, false).await;
    let controls = tempfile::tempdir().unwrap();
    let h = handler(controlled_cli(&fixture, controls.path()).to_str().unwrap()).await;
    let mut args = fixture.args.clone();
    let preview = success(&h, OPERATION, &args).await;
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = preview["plan_revision"].clone();
    let before = fixture.snapshot();

    for stage in ["original", "finished"] {
        let marker = controls.path().join(format!("rename-{stage}-global"));
        std::fs::write(&marker, "").unwrap();
        let (error, body) = call(&h, OPERATION, &args).await;
        let message = body["message"].as_str().unwrap();
        assert!(
            error
                && message.contains(&format!("The {stage} KiCad netlist"))
                && message.contains(r#"approved global net {"+5V"}"#),
            "{body:#}"
        );
        fixture.assert_unchanged(&before);
        std::fs::remove_file(marker).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn sheet_split_stale_approval_does_not_run_kicad() {
    let setup = handler("").await;
    let fixture = Fixture::new(&setup, false).await;
    let controls = tempfile::tempdir().unwrap();
    let h = handler(controlled_cli(&fixture, controls.path()).to_str().unwrap()).await;
    let mut args = fixture.args.clone();
    let preview = success(&h, OPERATION, &args).await;
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = preview["plan_revision"].clone();

    let invocations = controls.path().join("invocations");
    let prior = std::fs::read(&invocations).unwrap();
    let before = fixture.snapshot();
    let mut changed_request = args.clone();
    changed_request["boundary"]["ports"][0]["shape"] = json!("passive");
    let (error, body) = call(&h, OPERATION, &changed_request).await;
    assert!(error && body["error"]["kind"] == "stale_target", "{body:#}");
    assert_eq!(std::fs::read(&invocations).unwrap(), prior);
    fixture.assert_unchanged(&before);

    success(
        &h,
        "set_schematic_page",
        &json!({"schematic":fixture.child,"size":"A4"}),
    )
    .await;
    let before = fixture.snapshot();
    let (error, body) = call(&h, OPERATION, &args).await;
    assert!(error && body["error"]["kind"] == "stale_target", "{body:#}");
    assert_eq!(std::fs::read(invocations).unwrap(), prior);
    fixture.assert_unchanged(&before);
}

#[cfg(unix)]
#[tokio::test]
async fn sheet_split_declines_a_different_final_netlist_without_writing() {
    let setup = handler("").await;
    let fixture = Fixture::new(&setup, false).await;
    let controls = tempfile::tempdir().unwrap();
    let h = handler(controlled_cli(&fixture, controls.path()).to_str().unwrap()).await;
    let before = fixture.snapshot();
    let mut args = fixture.args.clone();
    let preview = success(&h, OPERATION, &args).await;
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = preview["plan_revision"].clone();
    std::fs::File::create(controls.path().join("fail-final")).unwrap();
    let (error, body) = call(&h, OPERATION, &args).await;
    assert!(
        error
            && body["message"]
                .to_string()
                .contains("Before/after KiCad netlists differ"),
        "{body:#}"
    );
    fixture.assert_unchanged(&before);
}

#[cfg(unix)]
#[tokio::test]
async fn sheet_split_applies_once_and_keeps_the_moved_identities() {
    let setup = handler("").await;
    let fixture = Fixture::new(&setup, false).await;
    let controls = tempfile::tempdir().unwrap();
    let h = handler(controlled_cli(&fixture, controls.path()).to_str().unwrap()).await;
    let before = fixture.snapshot();
    let mut args = fixture.args.clone();
    let preview = success(&h, OPERATION, &args).await;
    assert_eq!(preview["status"], "planned");
    fixture.assert_unchanged(&before);
    // The schema accepts 0.0 as the integer 0: same plan, echoed as an integer.
    args["boundary"]["ports"][0]["child_label_rotation"] = json!(0.0);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = preview["plan_revision"].clone();
    let applied = success(&h, OPERATION, &args).await;
    assert_eq!(applied["status"], "split");
    assert_eq!(applied["outcome"]["status"], "complete");
    assert_eq!(applied["boundary"], preview["boundary"]);

    let parent = parse_sexp(&read_consistent(&fixture.parent).unwrap()).unwrap();
    let child = parse_sexp(&read_consistent(&fixture.child).unwrap()).unwrap();
    let old_parent = parse_sexp(std::str::from_utf8(&before[&fixture.parent]).unwrap()).unwrap();
    let pins = parent.find("sheet").unwrap().find_all("pin");
    let labels = child.find_all("hierarchical_label");
    assert_eq!((pins.len(), labels.len()), (1, 1));
    assert_eq!(pins[0].get(1).and_then(SexpNode::as_str), Some("LED_EN"));
    assert_eq!(labels[0].find_str("shape"), Some("input"));
    let port = &applied["boundary"]["ports"][0];
    assert_eq!(port["child_label_rotation"], json!(0), "{port}");
    assert_eq!(pins[0].find_str("uuid"), port["parent_pin_uuid"].as_str());
    assert_eq!(
        labels[0].find_str("uuid"),
        port["child_label_uuid"].as_str()
    );
    let old_symbols = objects(&old_parent, "symbol");
    let child_symbols = objects(&child, "symbol");
    assert_eq!(child_symbols.len(), 8);
    let destination = args["destination_sheet_instance"].as_str().unwrap();
    for (uuid, moved) in child_symbols {
        assert_eq!(
            moved.find_all("pin"),
            old_symbols[uuid].find_all("pin"),
            "{uuid}"
        );
        let path = moved.find("instances").unwrap().find("project").unwrap();
        assert_eq!(
            path.find("path").unwrap().get(1).and_then(SexpNode::as_str),
            Some(destination)
        );
    }
    for uuid in CUT {
        assert!(!objects(&parent, "wire").contains_key(uuid));
        assert!(!objects(&child, "wire").contains_key(uuid));
    }
    assert_eq!(wire_metrics(&old_parent), (26, 48895));
    assert_eq!(wire_metrics(&parent), (20, 41148));
    // The child as the block was drawn and moved, with these routes.
    assert_eq!(wire_metrics(&child), (9, 8255));

    let after = fixture.snapshot();
    let (error, replay) = call(&h, OPERATION, &args).await;
    assert!(
        error && replay["error"]["kind"] == "stale_target",
        "{replay:#}"
    );
    fixture.assert_unchanged(&after);
}

#[cfg(unix)]
#[tokio::test]
async fn sheet_split_accepts_either_name_of_an_approved_rail() {
    let setup = handler("").await;
    let fixture = Fixture::new(&setup, false).await;
    // KiCad names a power net by the symbol's value. Wire a second rail
    // symbol to R3.1's +5V symbol, then rename it: +5V gains the name VCC.
    let tree = parse_sexp(&read_consistent(&fixture.parent).unwrap()).unwrap();
    let (x, y, _) = tree
        .find_all("symbol")
        .into_iter()
        .find(|symbol| super::super::property(symbol, "Reference") == Some("#PWR03"))
        .and_then(copperpour_sexp::schematic::parse_at)
        .unwrap();
    let added = success(
        &setup,
        "add_power_symbol",
        &json!({"schematic":fixture.parent,"power_net":"+5V","x":x - 5.08,"y":y}),
    )
    .await;
    success(
        &setup,
        "batch_add_wire",
        &json!({"schematic":fixture.parent,"wires":[{"x1":x - 5.08,"y1":y,"x2":x,"y2":y}]}),
    )
    .await;
    success(
        &setup,
        "edit_schematic_component",
        &json!({"schematic":fixture.parent,"reference":added["reference"],"value":"VCC"}),
    )
    .await;
    let controls = tempfile::tempdir().unwrap();
    let h = handler(controlled_cli(&fixture, controls.path()).to_str().unwrap()).await;
    let mut args = fixture.args.clone();
    args["boundary"]["keep_global_names"] = json!(["+5V", "GND", "VCC"]);
    let preview = success(&h, OPERATION, &args).await;
    assert_eq!(preview["verification"]["status"], "passed", "{preview:#}");
}

#[tokio::test]
#[ignore = "requires native KiCad CLI"]
async fn sheet_split_native_preserves_the_uncut_project_and_linked_board() {
    let cli = std::env::var("COPPERPOUR_TEST_KICAD_CLI").expect("configure KiCad CLI");
    let h = handler(&cli).await;
    for board in [false, true] {
        let fixture = Fixture::new(&h, board).await;
        let before = fixture.snapshot();
        let before_nets = native_snapshot(&fixture, &cli).await;
        let mut args = fixture.args.clone();
        let mut uncut = args.clone();
        uncut.as_object_mut().unwrap().remove("boundary");
        let (error, refusal) = call(&h, super::super::OPERATION, &uncut).await;
        assert!(
            error
                && refusal["message"]
                    .to_string()
                    .contains("Physical source boundary"),
            "{refusal:#}"
        );
        fixture.assert_unchanged(&before);
        let preview = success(&h, OPERATION, &args).await;
        assert_eq!(preview["verification"]["status"], "passed", "{preview:#}");
        assert_eq!(preview["status"], "planned");
        assert_eq!(preview["boundary"]["cut_wire_uuids"], json!(CUT));
        fixture.assert_unchanged(&before);
        args["dry_run"] = json!(false);
        args["expected_plan_revision"] = preview["plan_revision"].clone();
        let applied = success(&h, OPERATION, &args).await;
        assert_eq!(applied["status"], "split");
        assert_eq!(applied["boundary"], preview["boundary"]);
        assert_eq!(applied["plan_revision"], preview["plan_revision"]);
        assert!(applied["transaction_id"].is_string());
        let after_nets = native_snapshot(&fixture, &cli).await;
        assert_eq!(
            before_nets.keys().collect::<Vec<_>>(),
            after_nets.keys().collect::<Vec<_>>()
        );
        let renamed = before_nets
            .iter()
            .filter_map(|(pins, old)| {
                let new = &after_nets[pins];
                (old != new).then_some((old.as_str(), new.as_str()))
            })
            .collect::<Vec<_>>();
        assert_eq!(renamed, [("/LED_K", "/LED/LED_K")]);
        assert_eq!(after_nets.len(), 18);
        assert_eq!(after_nets.keys().map(Vec::len).sum::<usize>(), 41);
        let node = |reference: &str, number: &str| (reference.to_owned(), number.to_owned());
        assert_eq!(
            after_nets[&vec![node("R1", "1"), node("U1", "15")]],
            "/LED_EN"
        );
        let pins = success(
            &h,
            "validate_sheet_pins",
            &json!({"schematic":fixture.parent}),
        )
        .await;
        assert_eq!(pins["issues"], json!([]));
        let after = fixture.snapshot();
        if board {
            assert_eq!(applied["pcb_path_mapping"].as_object().unwrap().len(), 5);
            assert_eq!(
                applied["pcb_net_name_mapping"],
                json!({"/LED_K":"/LED/LED_K"})
            );
            let board_path = fixture.parent.with_extension("kicad_pcb");
            let pcb = parse_sexp(std::str::from_utf8(&after[&board_path]).unwrap()).unwrap();
            for (reference, uuid) in PARTS {
                let footprint = pcb
                    .find_all("footprint")
                    .into_iter()
                    .find(|f| super::super::property(f, "Reference") == Some(reference))
                    .unwrap();
                assert_eq!(
                    footprint.find_str("path").unwrap(),
                    format!("/{}/{uuid}", fixture.sheet_uuid)
                );
                if matches!(reference, "D1" | "Q1") {
                    let pad = footprint
                        .find_all("pad")
                        .into_iter()
                        .find(|pad| pad.get(1).and_then(SexpNode::as_str) == Some("1"))
                        .unwrap();
                    assert_eq!(pad.find_str("net"), Some("/LED/LED_K"));
                }
            }
        }
    }
}

async fn native_snapshot(fixture: &Fixture, cli: &str) -> BTreeMap<Vec<(String, String)>, String> {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        &fixture.parent,
        &fixture.child,
        &fixture.parent.with_extension("kicad_pro"),
    ] {
        std::fs::copy(path, dir.path().join(path.file_name().unwrap())).unwrap();
    }
    let root = dir.path().join(fixture.parent.file_name().unwrap());
    let target = dir.path().join("net.xml");
    cli::export_netlist(cli, &root, &target, "kicadxml")
        .await
        .unwrap();
    let source = read_consistent(&target).unwrap();
    let parsed = roxmltree::Document::parse(&source).unwrap();
    let nets = parsed
        .descendants()
        .filter(|n| n.has_tag_name("net"))
        .map(|net| {
            let mut pins: Vec<_> = net
                .children()
                .filter(|n| n.has_tag_name("node"))
                .map(|pin| {
                    (
                        pin.attribute("ref").unwrap().to_owned(),
                        pin.attribute("pin").unwrap().to_owned(),
                    )
                })
                .collect();
            pins.sort_unstable();
            (pins, net.attribute("name").unwrap().to_owned())
        })
        .collect();
    let paths = [ROOT.to_owned(), format!("{ROOT}/{}", fixture.sheet_uuid)]
        .into_iter()
        .collect();
    let erc = cli::run_erc_strict(cli, &root, &paths).await.unwrap();
    assert!(erc.violations.is_empty(), "{:?}", erc.violations);
    nets
}

fn objects<'a>(tree: &'a SexpNode, kind: &str) -> BTreeMap<&'a str, &'a SexpNode> {
    tree.find_all(kind)
        .into_iter()
        .map(|node| (node.find_str("uuid").unwrap(), node))
        .collect()
}

#[cfg(unix)]
fn wire_metrics(tree: &SexpNode) -> (usize, i64) {
    let wires = extract_wires(tree);
    let mm: f64 = wires.iter().map(|w| w.length()).sum();
    (wires.len(), (mm * 100.0).round() as i64)
}
