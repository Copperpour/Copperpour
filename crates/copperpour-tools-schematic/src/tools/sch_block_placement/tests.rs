use super::*;

use crate::test_support::with_unplaced_body_style;
use crate::tools::ServerConfig;
use copperpour_sexp::parse_sexp;
use copperpour_sexp::schematic::{Wire, extract_junctions, format_junction, format_wire};
use std::path::Path;

#[test]
fn inventory_uses_saved_pin_tips_for_rail_and_drawn_membership() {
    let source = include_str!(
        "../../../../copperpour-core/tests/fixtures/label_attachment_kicad10/power-rounded-pin/opamp_stage.kicad_sch"
    );
    let raw = source
        .replacen("(at 195.58 88.9 0)", "(at 195.58004 88.9 0)", 1)
        .replacen("(at -5.08 0 0)", "(at -5.07996 0 0)", 1);
    let tree = parse_sexp(&raw).unwrap();
    let inventory = Inventory::new(&tree).unwrap();
    let tip = |reference| {
        inventory
            .parts
            .values()
            .find(|part| part.inst.reference == reference)
            .unwrap()
            .pin("1")
            .unwrap()
    };
    let connector = tip("J2");
    let power = tip("#PWR01");
    assert_eq!(connector.tip, (190.5, 88.9));
    assert_eq!(connector.net, power.net);
    assert_eq!(connector.drawn, power.drawn);
    assert!(inventory.is_ground(connector.net));
}

pub(super) struct Sheet {
    dir: tempfile::TempDir,
    pub(super) tree: SexpNode,
    pub(super) path: std::path::PathBuf,
}

impl Sheet {
    pub(super) fn fixture(name: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let input = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
            .join("tests/fixtures/block_placement_kicad10")
            .join(name);
        let path = dir.path().join(format!("{name}.kicad_sch"));
        std::fs::copy(input.join(path.file_name().unwrap()), &path).unwrap();
        std::fs::copy(
            input.join(format!("{name}.kicad_pro")),
            path.with_extension("kicad_pro"),
        )
        .unwrap();
        let (_, tree) = read_saved_sheet(&path).unwrap();
        Self { dir, tree, path }
    }

    pub(super) fn id(&self, reference: &str) -> Value {
        let inventory = Inventory::new(&self.tree).unwrap();
        let part = inventory
            .parts
            .values()
            .find(|p| p.inst.reference == reference)
            .unwrap();
        json!(part.id)
    }

    fn saved(&self) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
        std::fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    async fn call(&self, args: Value) -> (Value, Value) {
        self.call_as("preview_block_placement", args).await
    }

    pub(super) async fn call_as(&self, name: &str, args: Value) -> (Value, Value) {
        let saved = self.saved();
        let reply = Self::dispatch(name, args).await;
        assert_eq!(self.saved(), saved);
        let body: Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        (reply, body)
    }

    async fn dispatch(name: &str, args: Value) -> Value {
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 776, "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }))
            .await
            .unwrap()
            .result
            .unwrap()
    }

    pub(super) async fn serve(&self, args: Value) -> Value {
        let (reply, body) = self.call(args).await;
        assert_ne!(reply["isError"], true, "{reply}");
        assert_eq!(
            body["revision"],
            crate::hex::sha256_hex(&std::fs::read(&self.path).unwrap())
        );
        body
    }

    async fn refuses(&self, args: Value, kind: &str) -> Value {
        let (reply, body) = self.call(args).await;
        assert_eq!(reply["isError"], true, "{reply}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert!(body.get("plan").is_none(), "{body}");
        body["error"].clone()
    }

    pub(super) fn replay(&self, plan: &Value) -> SexpNode {
        let mut tree = self.tree.clone();
        let SexpNode::List(items) = &mut tree else {
            unreachable!()
        };
        items.retain(|item| {
            let id = item.find_str("uuid");
            ![
                "remove_wire_uuids",
                "remove_junction_uuids",
                "removed_power_symbol_uuids",
            ]
            .into_iter()
            .any(|key| {
                plan[key]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v.as_str() == id)
            })
        });
        for key in ["poses", "field_moves", "note_moves", "no_connect_moves"] {
            for change in plan[key].as_array().unwrap() {
                let node = items
                    .iter_mut()
                    .find(|n| n.find_str("uuid") == change["uuid"].as_str())
                    .unwrap();
                let node = if key == "field_moves" {
                    let SexpNode::List(fields) = node else {
                        unreachable!()
                    };
                    fields.retain(|f| f.head() != Some("fields_autoplaced"));
                    fields
                        .iter_mut()
                        .find(|f| {
                            f.head() == Some("property")
                                && f.get(1).and_then(SexpNode::as_str) == change["field"].as_str()
                        })
                        .unwrap()
                } else {
                    node
                };
                let angle = change["rotation"]
                    .as_f64()
                    .unwrap_or_else(|| copperpour_sexp::schematic::parse_at(node).unwrap().2);
                poses::set_at(
                    node,
                    (
                        change["x"].as_f64().unwrap(),
                        change["y"].as_f64().unwrap(),
                        angle,
                    ),
                )
                .unwrap();
            }
        }
        for wire in plan["add_wires"].as_array().unwrap() {
            let [(x1, y1), (x2, y2)]: [inventory::Point; 2] =
                serde_json::from_value(wire.clone()).unwrap();
            items.push(parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
        }
        for dot in plan["add_junctions"].as_array().unwrap() {
            let (x, y): inventory::Point = serde_json::from_value(dot.clone()).unwrap();
            items.push(parse_sexp(&format_junction(x, y)).unwrap());
        }
        tree
    }

    pub(super) fn with_tree(mut self, tree: SexpNode) -> Self {
        std::fs::write(&self.path, candidate::to_source(&tree)).unwrap();
        self.tree = tree;
        self
    }

    fn export_fixture_pair(&self, replay: &SexpNode) {
        self.export_named_fixture_pair(self.path.file_stem().unwrap(), replay);
    }

    pub(super) fn export_named_fixture_pair(&self, pair: &std::ffi::OsStr, replay: &SexpNode) {
        let Some(root) = std::env::var_os("BLOCK_PLACEMENT_DUMP_DIR") else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        for role in ["before", "after"] {
            let dir = root.join(pair).join(role);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(self.path.file_name().unwrap());
            std::fs::copy(
                self.path.with_extension("kicad_pro"),
                path.with_extension("kicad_pro"),
            )
            .unwrap();
            if role == "before" {
                std::fs::copy(&self.path, path).unwrap();
            } else {
                std::fs::write(path, candidate::to_source(replay)).unwrap();
            }
        }
    }

    fn opamp(&self) -> Value {
        json!({
            "schematic": self.path,
            "anchor": self.id("U1"),
            "members": [self.id("R1"), self.id("R2"), self.id("R3"), self.id("C1")],
            "assignments": [{"member": self.id("C1"), "anchor_pin": "5"}],
            "connectors": [
                {"connector": self.id("J1"), "connector_pin": "1", "port": self.id("R1"), "port_pin": "1"},
                {"connector": self.id("J2"), "connector_pin": "1", "port": self.id("U1"), "port_pin": "1"}
            ]
        })
    }
}

fn by_reference<'a, 's>(inventory: &'s Inventory<'a>, reference: &str) -> &'s Part<'a> {
    inventory
        .parts
        .values()
        .find(|part| part.inst.reference == reference)
        .unwrap()
}

fn push_wire(items: &mut Vec<SexpNode>, (x1, y1): inventory::Point, (x2, y2): inventory::Point) {
    items.push(parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
}

fn isolate_symbols(tree: &SexpNode, keep: &[&str]) -> SexpNode {
    let mut tree = tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|item| match item.head() {
        Some("symbol") => item.find_str("uuid").is_some_and(|id| keep.contains(&id)),
        Some("wire" | "junction") => false,
        _ => true,
    });
    tree
}

#[tokio::test]
async fn preview_carries_the_moved_connectors_no_connect() {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let anchor = by_reference(&inventory, "U1");
    let connector = by_reference(&inventory, "J2");
    let spare = connector.pin("2").unwrap();
    let marker = "77600000-0000-4000-8000-000000000012";
    let (x, y) = spare.tip;
    let mut tree = isolate_symbols(&sheet.tree, &[anchor.id.uuid, connector.id.uuid]);
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    push_wire(
        items,
        anchor.pin("1").unwrap().tip,
        connector.pin("1").unwrap().tip,
    );
    items.push(parse_sexp(&format!(r#"(no_connect (at {x} {y}) (uuid "{marker}"))"#)).unwrap());
    let sheet = sheet.with_tree(tree);
    let connector = sheet.id("J2");
    let args = json!({
        "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [],
        "connectors": [{"connector": connector, "connector_pin": "1", "port": sheet.id("U1"), "port_pin": "1"}]
    });
    let report = sheet.serve(args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let pose = report["plan"]["poses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pose| pose["uuid"] == connector["uuid"])
        .unwrap();
    let next = step(
        (pose["x"].as_f64().unwrap(), pose["y"].as_f64().unwrap()),
        (-2.0, 1.0),
        2.54,
    );
    assert_ne!((x, y), next);
    assert_eq!(
        report["plan"]["no_connect_moves"],
        json!([{"uuid": marker, "x": next.0, "y": next.1}])
    );

    // Inspect the actual candidate, not the test replayer (which also calls set_at).
    let request = Request::parse(&args).unwrap();
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let labels = extract_labels(&sheet.tree);
    let topology = topology::Topology::new(&sheet.tree, &inventory, &labels);
    let changes = place(
        inventory.symbol(request.anchor).unwrap(),
        &inventory,
        &topology,
        &[],
        &request,
        0,
    )
    .unwrap();
    let candidate = candidate::build(
        &sheet.tree,
        &inventory,
        &topology,
        &changes,
        Default::default(),
    )
    .unwrap();
    let moved = candidate.find("no_connect").unwrap();
    assert_eq!(moved.find_str("uuid"), Some(marker));
    let at = moved.find("at").unwrap();
    assert_eq!(
        at.children().unwrap().len(),
        3,
        "a no-connect has no rotation"
    );
    assert_eq!(
        copperpour_sexp::schematic::parse_at(moved),
        Some((next.0, next.1, 0.0))
    );
}

#[test]
fn a_mirrored_quarter_turn_moves_hidden_fields_with_the_symbol() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut tree = sheet.tree.clone();
    let id = sheet.id("R1");
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let symbol = items
        .iter_mut()
        .find(|n| n.find_str("uuid") == id["uuid"].as_str())
        .unwrap();
    let SexpNode::List(properties) = symbol else {
        unreachable!()
    };
    properties.push(parse_sexp("(mirror x)").unwrap());
    properties.push(parse_sexp(r#"(property "Witness" "hidden" (at 78.74 134.62 0) (effects (font (size 1.27 1.27)) (hide yes)))"#).unwrap());
    let inventory = Inventory::new(&tree).unwrap();
    let part = by_reference(&inventory, "R1");
    let next = Pose {
        x: 101.6,
        y: 152.4,
        rotation: 90.0,
    };
    let moved = next.relocate(part).unwrap();
    let field = moved
        .find_all("property")
        .into_iter()
        .find(|f| f.get(1).and_then(SexpNode::as_str) == Some("Witness"))
        .unwrap();
    // The old offset (+2.54, +3.81) becomes (-3.81, +2.54) under a mirrored turn.
    assert_eq!(
        copperpour_sexp::schematic::parse_at(field),
        Some((97.79, 154.94, 90.0))
    );
}

#[tokio::test]
async fn a_series_redraw_refuses_to_erase_a_dangling_spur() {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let near = by_reference(&inventory, "R1").pin("2").unwrap().tip;
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    push_wire(items, near, step(near, (1.0, 0.0), 5.08));
    let sheet = sheet.with_tree(tree);
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [sheet.id("R1")]
        }))
        .await;
    assert_eq!(
        report["blockers"],
        json!(["a wire island has a dangling end without an attachment"]),
        "{report}"
    );
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null(), "{report}");
}

#[tokio::test]
async fn series_preview_refuses_a_lane_that_detours_via_a_label() {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let anchor = by_reference(&inventory, "U1");
    let resistor = by_reference(&inventory, "R1");
    let served = anchor.pin("3").unwrap().tip;
    let near = resistor.pin("2").unwrap().tip;
    let mut tree = isolate_symbols(&sheet.tree, &[anchor.id.uuid, resistor.id.uuid]);
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    // A foreign wire ends on the straight lane. The label below it gives
    // the router a way around the obstruction without joining that wire.
    let label = (114.3, 88.9);
    for (a, b) in [
        (near, (near.0, 142.24)),
        ((near.0, 142.24), (label.0, 142.24)),
        ((label.0, 142.24), label),
        (label, (served.0, label.1)),
        ((served.0, label.1), served),
    ] {
        push_wire(items, a, b);
    }
    push_wire(items, (116.84, 86.36), (116.84, 78.74));
    items.push(
        parse_sexp(
            r#"(label "FOREIGN" (at 116.84 78.74 0) (effects (font (size 0.5 0.5)) (justify left bottom))
           (uuid "77600000-0000-4000-8000-000000000015"))"#,
        )
        .unwrap(),
    );
    items.push(
        parse_sexp(
            r#"(label "S" (at 114.3 88.9 90) (effects (font (size 0.5 0.5)) (justify left bottom))
           (uuid "77600000-0000-4000-8000-000000000014"))"#,
        )
        .unwrap(),
    );
    let sheet = sheet.with_tree(tree);
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [sheet.id("R1")]
        }))
        .await;
    assert_eq!(
        report["blockers"],
        json!(["R1 cannot be wired in a straight series lane"]),
        "{report}"
    );
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null(), "{report}");
}

#[tokio::test]
async fn a_moving_terminal_cannot_land_on_an_existing_label() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = json!({
        "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [],
        "connectors": [{"connector": sheet.id("J2"), "connector_pin": "1", "port": sheet.id("U1"), "port_pin": "1"}]
    });
    let request = Request::parse(&args).unwrap();
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let connector = by_reference(&inventory, "J2");
    let labels = extract_labels(&sheet.tree);
    let topology = topology::Topology::new(&sheet.tree, &inventory, &labels);
    let changes = place(
        inventory.symbol(request.anchor).unwrap(),
        &inventory,
        &topology,
        &[],
        &request,
        0,
    )
    .unwrap();
    let (x, y) = changes.poses[connector.id.uuid].tip(connector, connector.pin("1").unwrap());
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(
        parse_sexp(&format!(
            r#"(label "LANDING" (at {x} {y} 0)
            (effects (font (size 1.27 1.27)) (justify left bottom)))"#
        ))
        .unwrap(),
    );
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(args).await;
    assert_eq!(
        report["blockers"],
        json!(["two terminals would directly touch after placement"]),
        "{report}"
    );
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null(), "{report}");
}

#[tokio::test]
async fn bypass_preview_refuses_a_ground_marker_that_cannot_be_below_it() {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let anchor = by_reference(&inventory, "U1");
    let capacitor = by_reference(&inventory, "C1");
    let supply = by_reference(&inventory, "#PWR01");
    let pin = capacitor.pin("2").unwrap();
    let marker = by_reference(&inventory, "#PWR07");
    // Anchor the only ground marker above every local pose. The multi-wire
    // ground run is not a private lead, so the search cannot move the marker.
    let high = (177.8, 40.64);
    let high_x = 220.98;
    let mut tree = isolate_symbols(
        &sheet.tree,
        &[
            anchor.id.uuid,
            capacitor.id.uuid,
            supply.id.uuid,
            marker.id.uuid,
        ],
    );
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let a = anchor.pin("5").unwrap().tip;
    let b = capacitor.pin("1").unwrap().tip;
    let c = supply.pin("1").unwrap().tip;
    for (a, b) in [(c, a), (a, (b.0, a.1)), ((b.0, a.1), b)] {
        push_wire(items, a, b);
    }
    let node = items
        .iter_mut()
        .find(|n| n.find_str("uuid") == Some(marker.id.uuid))
        .unwrap();
    // Face the marker upward so a lead approaching from below clears its
    // body and Value. Its position, not an overlap, must block the bypass.
    *node = Pose::with_tip(marker, marker.pin("1").unwrap(), high, 180.0)
        .relocate(marker)
        .unwrap();
    let below = step(pin.tip, (0.0, 1.0), MIN_WIRE);
    for (a, b) in [
        (pin.tip, below),
        (below, (high_x, below.1)),
        ((high_x, below.1), (high_x, high.1)),
        ((high_x, high.1), high),
    ] {
        push_wire(items, a, b);
    }
    let sheet = sheet.with_tree(tree);
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [sheet.id("C1")],
            "assignments": [{"member": sheet.id("C1"), "anchor_pin": "5"}]
        }))
        .await;
    assert_eq!(
        report["blockers"],
        json!(["C1 needs a nearby drawn supply path and a ground lead below it"]),
        "{report}"
    );
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null(), "{report}");
}

#[tokio::test]
async fn feedback_preview_refuses_a_staggered_lane() {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let resistor = by_reference(&inventory, "R2");
    let old = resistor.pin("2").unwrap().tip;
    let wire = inventory
        .wires
        .iter()
        .find(|w| w.ends().contains(&old))
        .unwrap();
    let other = wire.ends().into_iter().find(|&p| p != old).unwrap();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let mut lib = resistor.lib.clone();
    let SexpNode::List(fields) = &mut lib else {
        unreachable!()
    };
    fields[1] = SexpNode::Str("Device:R_Staggered".into());
    for unit in fields.iter_mut().filter(|n| n.head() == Some("symbol")) {
        let SexpNode::List(unit) = unit else {
            unreachable!()
        };
        let name = unit[1].as_str().unwrap().replacen("R_", "R_Staggered_", 1);
        unit[1] = SexpNode::Str(name);
        if let Some(pin) = unit
            .iter_mut()
            .find(|n| n.head() == Some("pin") && n.find_str("number") == Some("2"))
        {
            poses::set_at(pin, (5.08, -3.81, 90.0)).unwrap();
        }
    }
    let SexpNode::List(libraries) = items
        .iter_mut()
        .find(|n| n.head() == Some("lib_symbols"))
        .unwrap()
    else {
        unreachable!()
    };
    libraries.push(lib);
    let SexpNode::List(instance) = items
        .iter_mut()
        .find(|n| n.find_str("uuid") == Some(resistor.id.uuid))
        .unwrap()
    else {
        unreachable!()
    };
    *instance
        .iter_mut()
        .find(|n| n.head() == Some("lib_id"))
        .unwrap() = parse_sexp(r#"(lib_id "Device:R_Staggered")"#).unwrap();
    items.retain(|n| n.find_str("uuid") != wire.uuid.as_deref());
    let new = step(old, (1.0, 0.0), 5.08);
    push_wire(items, new, (new.0, other.1));
    push_wire(items, (new.0, other.1), other);
    let sheet = sheet.with_tree(tree);
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [sheet.id("R2")]
        }))
        .await;
    assert_eq!(
        report["blockers"],
        json!(["R2 has no feedback lane above or below the anchor"]),
        "{report}"
    );
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null(), "{report}");
}

#[tokio::test]
async fn missing_placed_targets_return_stale_target() {
    let sheet = Sheet::fixture("opamp_stage");
    let absent = "00000000-0000-0000-0000-000000000000";
    assert!(
        !std::fs::read_to_string(&sheet.path)
            .unwrap()
            .contains(absent)
    );
    for (field, value) in [
        ("anchor", json!({"uuid": absent, "unit": 1})),
        ("fixed_uuids", json!([absent])),
        ("note_uuids", json!([absent])),
    ] {
        let mut args = sheet.opamp();
        args[field] = value;
        let error = sheet.refuses(args, "stale_target").await;
        assert_eq!(error["target"], absent);
        assert!(error["reason"].as_str().unwrap().contains(field));
    }
    let mut args = sheet.opamp();
    args["assignments"][0]["member"]["uuid"] = json!(absent);
    let error = sheet.refuses(args, "stale_target").await;
    assert_eq!(error["target"], absent);
    assert!(
        error["reason"]
            .as_str()
            .unwrap()
            .contains("assignments[0].member.uuid")
    );
}

#[tokio::test]
async fn duplicate_placed_uuid_returns_ambiguous_target() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let anchor = args["anchor"]["uuid"].as_str().unwrap();
    let mut tree = sheet.tree.clone();
    let duplicate = tree
        .find_all("symbol")
        .into_iter()
        .find(|node| node.find_str("uuid") == Some(anchor))
        .unwrap()
        .clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(duplicate);
    let sheet = sheet.with_tree(tree);
    let error = sheet.refuses(args.clone(), "ambiguous_target").await;
    assert_eq!(error["target"], format!("schematic UUID {anchor}"));
    assert_eq!(error["candidates"], json!(["symbol", "symbol"]));
}

#[tokio::test]
async fn invalid_selection_reports_the_exact_argument_path() {
    let sheet = Sheet::fixture("opamp_stage");
    for (path, field) in [
        ("/anchor/unit", "anchor.unit"),
        ("/members/0/unit", "members[0].unit"),
        ("/assignments/0/member/unit", "assignments[0].member.unit"),
        (
            "/connectors/0/connector/unit",
            "connectors[0].connector.unit",
        ),
        ("/connectors/0/port/unit", "connectors[0].port.unit"),
        ("/assignments/0/anchor_pin", "assignments[0].anchor_pin"),
        ("/connectors/0/connector_pin", "connectors[0].connector_pin"),
        ("/connectors/0/port_pin", "connectors[0].port_pin"),
    ] {
        let mut args = sheet.opamp();
        *args.pointer_mut(path).unwrap() = if path.ends_with("/unit") {
            json!(999)
        } else {
            json!("no_such_pin")
        };
        let error = sheet.refuses(args, "invalid_argument").await;
        assert_eq!(error["field"], field);
    }
}

#[tokio::test]
async fn shared_rail_is_not_membership_evidence() {
    let sheet = Sheet::fixture("shared_rail");
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": []
        }))
        .await;
    assert_eq!(report["status"], "unchanged");
    assert!(report["plan"].is_null());
    for reference in ["C1", "C2", "R1"] {
        let member = report["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["reference"] == reference)
            .unwrap();
        assert_eq!(member["suggested"], false, "{report}");
        assert!(
            member["competing_pins"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["reference"] == "U2"),
            "{report}"
        );
    }
}

fn labelled_bypass_request(sheet: &Sheet, pin: &str) -> Value {
    json!({
        "schematic": sheet.path,
        "anchor": sheet.id("U1"),
        "members": [sheet.id("C2")],
        "assignments": [{"member": sheet.id("C2"), "anchor_pin": pin}],
    })
}

#[tokio::test]
async fn labelled_bypass_wires_the_assigned_supply_without_writing() {
    let sheet = Sheet::fixture("labelled_bypass");
    let request = labelled_bypass_request(&sheet, "5");
    let preview = sheet.serve(request.clone()).await;
    assert!(
        matches!(
            preview["status"].as_str(),
            Some("improved" | "grouping_adds_wire")
        ),
        "{preview}"
    );
    let plan = &preview["plan"];
    assert_eq!(plan["removed_power_symbol_uuids"], json!([]));
    assert_eq!(plan["poses"].as_array().unwrap().len(), 1, "{plan}");
    assert_eq!(plan["poses"][0]["uuid"], request["members"][0]["uuid"]);
    let replay = sheet.replay(plan);
    sheet.export_fixture_pair(&replay);
    let inventory = Inventory::new(&replay).unwrap();
    let anchor = by_reference(&inventory, "U1");
    let member = by_reference(&inventory, "C2");
    assert_eq!(
        member.pin("1").unwrap().drawn,
        anchor.pin("5").unwrap().drawn
    );
    assert_ne!(
        member.pin("1").unwrap().drawn,
        anchor.pin("3").unwrap().drawn
    );
    assert_eq!(replay.find_all("label"), sheet.tree.find_all("label"));
    let tap = extract_junctions(&replay)
        .into_iter()
        .find(|&(x, y)| x == 124.46 && (81.28 - y).abs() <= 20.32)
        .expect("a junction near U1.5");
    let wires = extract_wires(&replay);
    assert_eq!(
        wires
            .iter()
            .filter(|wire| wire.ends().contains(&tap))
            .count(),
        3
    );
    for pin in &member.pins {
        let lead = pin.lib.placed_segment(Pose::of(member).transform(member));
        let lead = Wire {
            x1: lead.tip.0,
            y1: lead.tip.1,
            x2: lead.root.0,
            y2: lead.root.1,
            uuid: None,
        };
        assert!(
            !wires
                .iter()
                .any(|wire| super::super::sch_layout_score::collinear_overlap(wire, &lead)),
            "replayed wire overlaps C2.{}'s pin lead",
            pin.lib.number
        );
    }
    let sheet = sheet.with_tree(replay);
    let mut membership = request;
    membership["members"] = json!([]);
    membership.as_object_mut().unwrap().remove("assignments");
    let preview = sheet.serve(membership).await;
    assert_eq!(preview["suggestions"].as_array().unwrap().len(), 1);
    assert_eq!(preview["suggestions"][0]["reference"], "C2");
    assert_eq!(preview["suggestions"][0]["suggested"], false);
    let anchor_pins = preview["suggestions"][0]["anchor_pins"].as_array().unwrap();
    assert_eq!(anchor_pins.len(), 1);
    assert_eq!(anchor_pins[0]["pin"], "5");
    assert_eq!(preview["suggestions"][0]["competing_pins"], json!([]));
}

#[tokio::test]
async fn labelled_bypass_tees_at_the_label_tip_when_the_wire_cannot_take_one() {
    let sheet = Sheet::fixture("labelled_bypass");
    // U1.5's wire jogs aside after one 2.54 mm stub, so no point straight
    // above the pin can take a tee. The tee falls back to the label tip.
    let tip = (121.92, 60.96);
    let source = std::fs::read_to_string(&sheet.path)
        .unwrap()
        .replacen(
            "(xy 124.46 81.28) (xy 124.46 30.48)",
            "(xy 124.46 81.28) (xy 124.46 78.74)",
            1,
        )
        .replacen("(at 124.46 30.48 0)", "(at 121.92 60.96 0)", 1);
    let mut tree = parse_sexp(&source).unwrap();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    push_wire(items, (124.46, 78.74), (tip.0, 78.74));
    push_wire(items, (tip.0, 78.74), tip);
    let sheet = sheet.with_tree(tree);
    let preview = sheet.serve(labelled_bypass_request(&sheet, "5")).await;
    assert_eq!(preview["status"], "grouping_adds_wire", "{preview}");
    let plan = &preview["plan"];
    let added: Vec<[inventory::Point; 2]> =
        serde_json::from_value(plan["add_wires"].clone()).unwrap();
    // The supply wire at the tip is vertical, so a horizontal wire ending
    // there is the branch, not a piece of a split supply wire.
    assert!(
        added
            .iter()
            .any(|wire| wire.contains(&tip) && wire[0].1 == wire[1].1),
        "{plan}"
    );
    let replay = sheet.replay(plan);
    sheet.export_named_fixture_pair(std::ffi::OsStr::new("labelled_bypass_label_tip"), &replay);
    let inventory = Inventory::new(&replay).unwrap();
    assert_eq!(
        by_reference(&inventory, "C2").pin("1").unwrap().drawn,
        by_reference(&inventory, "U1").pin("5").unwrap().drawn
    );
    assert_eq!(
        super::super::sch_block_move::pin_net_changes(&sheet.tree, &replay),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn labelled_bypass_requires_an_explicit_supply_input() {
    let sheet = Sheet::fixture("labelled_bypass");
    let mut unassigned = labelled_bypass_request(&sheet, "5");
    unassigned.as_object_mut().unwrap().remove("assignments");
    let assert_blocked = |preview: Value, reason| {
        assert_eq!(preview["status"], "blocked", "{preview}");
        assert!(preview["plan"].is_null(), "{preview}");
        assert_eq!(preview["blockers"], json!([format!("C2: {reason}")]));
    };
    assert_blocked(
        sheet.serve(labelled_bypass_request(&sheet, "3")).await,
        "the assigned anchor pin is not a supply pin",
    );

    // Remove the other supply connection so the usual unique-owner rule
    // cannot satisfy the explicit-assignment requirement by accident.
    let signal = extract_labels(&sheet.tree)
        .into_iter()
        .find(|label| (label.x, label.y) == (116.84, 86.36))
        .unwrap();
    let result = Sheet::dispatch(
        "batch_delete",
        json!({"schematic": sheet.path, "uuids": [signal.uuid.unwrap()]}),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    assert_blocked(
        sheet.serve(unassigned).await,
        "assign the supply pin served by this capacitor",
    );
}

#[tokio::test]
async fn labelled_bypass_requires_a_power_input_on_the_return() {
    let sheet = Sheet::fixture("labelled_bypass");
    let request = labelled_bypass_request(&sheet, "5");
    let signal = extract_labels(&sheet.tree)
        .into_iter()
        .find(|label| (label.x, label.y) == (116.84, 86.36))
        .unwrap();
    let old_return = extract_labels(&sheet.tree)
        .into_iter()
        .find(|label| label.net == "MB_GND" && label.x == 124.46)
        .unwrap();
    let result = Sheet::dispatch(
        "batch_delete",
        json!({"schematic": sheet.path, "uuids": [signal.uuid.unwrap(), old_return.uuid.unwrap()]}),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    let result = Sheet::dispatch(
        "batch_add_schematic_net_label",
        json!({
            "schematic": sheet.path,
            "labels": [{"net": "MB_GND", "x": signal.x, "y": signal.y, "rotation": 180}]
        }),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    let inventory = Inventory::new(&saved).unwrap();
    assert_eq!(
        by_reference(&inventory, "C2").pin("2").unwrap().net,
        by_reference(&inventory, "U1").pin("3").unwrap().net,
    );
    let preview = sheet.serve(request).await;
    assert_eq!(preview["status"], "blocked", "{preview}");
    assert!(preview["plan"].is_null(), "{preview}");
    assert_eq!(
        preview["blockers"],
        json!(["C2: the bypass needs a labelled ground net reaching an anchor power input"])
    );
}

#[tokio::test]
async fn labelled_bypass_does_not_guess_which_power_input_is_the_return() {
    let sheet = Sheet::fixture("labelled_bypass");
    let request = labelled_bypass_request(&sheet, "5");
    // Both power inputs still reach the capacitor electrically.
    let result = Sheet::dispatch(
        "rename_schematic_net_label",
        json!({
            "schematic": sheet.path,
            "net": "MB_GND",
            "scope": "sheet",
            "new_name": "GND_BIAS",
        }),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    let inventory = Inventory::new(&saved).unwrap();
    assert_eq!(
        by_reference(&inventory, "C2").pin("2").unwrap().net,
        by_reference(&inventory, "U1").pin("2").unwrap().net,
    );
    let preview = sheet.serve(request).await;
    assert_eq!(preview["status"], "blocked", "{preview}");
    assert!(preview["plan"].is_null(), "{preview}");
    assert_eq!(
        preview["blockers"],
        json!(["C2: the bypass needs a labelled ground net reaching an anchor power input"])
    );
}

fn edit_lib_pin(
    tree: &mut SexpNode,
    lib_id: &str,
    pin_number: &str,
    new_name: &str,
    new_electrical_type: Option<&str>,
) {
    fn visit(
        node: &mut SexpNode,
        pin_number: &str,
        new_name: &str,
        new_type: Option<&str>,
    ) -> bool {
        let SexpNode::List(items) = node else {
            return false;
        };
        if matches!(items.first(), Some(SexpNode::Atom(tag)) if tag == "pin")
            && items
                .iter()
                .find(|child| child.head() == Some("number"))
                .and_then(|child| child.get(1))
                .and_then(SexpNode::as_str)
                == Some(pin_number)
        {
            if let Some(electrical_type) = new_type {
                items[1] = SexpNode::Atom(electrical_type.to_owned());
            }
            let name_node = items
                .iter_mut()
                .find(|child| child.head() == Some("name"))
                .expect("pin name node");
            let SexpNode::List(name_items) = name_node else {
                unreachable!()
            };
            name_items[1] = SexpNode::Str(new_name.to_owned());
            return true;
        }
        items
            .iter_mut()
            .any(|child| visit(child, pin_number, new_name, new_type))
    }
    let SexpNode::List(root) = tree else {
        unreachable!()
    };
    let lib_symbols = root
        .iter_mut()
        .find(|node| node.head() == Some("lib_symbols"))
        .expect("lib_symbols");
    let SexpNode::List(libs) = lib_symbols else {
        unreachable!()
    };
    let lib = libs
        .iter_mut()
        .find(|node| {
            node.head() == Some("symbol") && node.get(1).and_then(SexpNode::as_str) == Some(lib_id)
        })
        .expect("target lib symbol");
    assert!(
        visit(lib, pin_number, new_name, new_electrical_type),
        "pin {pin_number} in {lib_id}"
    );
}

async fn rename_net_on_sheet(sheet: &Sheet, old: &str, new: &str) {
    let result = Sheet::dispatch(
        "rename_schematic_net_label",
        json!({
            "schematic": sheet.path,
            "net": old,
            "scope": "sheet",
            "new_name": new,
            "allow_merge": true,
        }),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
}

async fn assert_labelled_bypass_blocked(sheet: Sheet, reason: &str) {
    let preview = sheet.serve(labelled_bypass_request(&sheet, "5")).await;
    assert_eq!(preview["status"], "blocked", "{preview}");
    assert!(preview["plan"].is_null(), "{preview}");
    assert_eq!(preview["blockers"], json!([format!("C2: {reason}")]));
    // A blocked candidate must not be suggested in the membership preview.
    let mut membership = labelled_bypass_request(&sheet, "5");
    membership["members"] = json!([]);
    membership.as_object_mut().unwrap().remove("assignments");
    let m = sheet.serve(membership).await;
    let suggestions = m["suggestions"].as_array().unwrap();
    assert!(!suggestions.is_empty(), "{m}");
    for suggestion in suggestions {
        assert_eq!(suggestion["suggested"], false, "{m}");
        assert_eq!(suggestion["reason"], reason, "{m}");
    }
}

#[tokio::test]
async fn labelled_bypass_accepts_return_pin_evidence_for_non_gnd_suffix_labels() {
    // Unmodified stock 74xGxx:74LVC1G07 from shared_rail has VCC (pin 5, power_in)
    // and GND (pin 3, power_in). Convert to label-only +3V3 and AGND rails.
    let shared = Sheet::fixture("shared_rail");
    let shared_inventory = Inventory::new(&shared.tree).unwrap();
    let keep_symbols = [
        by_reference(&shared_inventory, "U1").id.uuid,
        by_reference(&shared_inventory, "C1").id.uuid,
    ];
    let keep_wires = [
        ((96.52, 66.04), (96.52, 63.5)),
        ((96.52, 86.36), (96.52, 88.9)),
        ((144.78, 127.0), (144.78, 124.46)),
        ((144.78, 134.62), (144.78, 137.16)),
    ];
    let mut delete_uuids: Vec<String> = Vec::new();
    for node in shared.tree.children().into_iter().flatten() {
        let Some(uuid) = node.find_str("uuid") else {
            continue;
        };
        let keep = match node.head() {
            Some("symbol") => keep_symbols.contains(&uuid),
            Some("wire") => extract_wires(&shared.tree)
                .into_iter()
                .find(|w| w.uuid.as_deref() == Some(uuid))
                .is_some_and(|w| {
                    let [a, b] = w.ends();
                    keep_wires
                        .iter()
                        .any(|&(p, q)| (a == p && b == q) || (a == q && b == p))
                }),
            Some("no_connect") => uuid == "e02adc59-964e-47b9-8e71-2524ad626749",
            Some("junction") => false,
            _ => true,
        };
        if !keep {
            delete_uuids.push(uuid.to_owned());
        }
    }
    let result = Sheet::dispatch(
        "batch_delete",
        json!({"schematic": shared.path, "uuids": delete_uuids}),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    let result = Sheet::dispatch(
        "batch_add_schematic_net_label",
        json!({
            "schematic": shared.path,
            "labels": [
                {"net": "+3V3", "x": 96.52, "y": 63.5, "rotation": 0},
                {"net": "AGND", "x": 96.52, "y": 88.9, "rotation": 0},
                {"net": "+3V3", "x": 144.78, "y": 124.46, "rotation": 0},
                {"net": "AGND", "x": 144.78, "y": 137.16, "rotation": 0},
            ]
        }),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    let (_, shared_saved) = read_saved_sheet(&shared.path).unwrap();
    let shared = shared.with_tree(shared_saved);
    let shared_request = json!({
        "schematic": shared.path,
        "anchor": shared.id("U1"),
        "members": [shared.id("C1")],
        "assignments": [{"member": shared.id("C1"), "anchor_pin": "5"}],
    });
    let preview = shared.serve(shared_request.clone()).await;
    assert!(
        matches!(
            preview["status"].as_str(),
            Some("improved" | "grouping_adds_wire")
        ),
        "{preview}"
    );
    let replay = shared.replay(&preview["plan"]);
    shared.export_named_fixture_pair(std::ffi::OsStr::new("labelled_bypass_agnd"), &replay);
    let replay_inv = Inventory::new(&replay).unwrap();
    assert_eq!(
        by_reference(&replay_inv, "C1").pin("1").unwrap().drawn,
        by_reference(&replay_inv, "U1").pin("5").unwrap().drawn
    );
    assert_eq!(replay.find_all("label"), shared.tree.find_all("label"));
    let mut shared_membership = shared_request;
    shared_membership["members"] = json!([]);
    shared_membership
        .as_object_mut()
        .unwrap()
        .remove("assignments");
    let membership_preview = shared.serve(shared_membership).await;
    assert_eq!(
        membership_preview["suggestions"].as_array().unwrap().len(),
        1
    );
    assert_eq!(membership_preview["suggestions"][0]["suggested"], false);
    assert_eq!(
        membership_preview["suggestions"][0]["anchor_pins"],
        json!([{"uuid": shared.id("U1")["uuid"], "unit": 1, "reference": "U1", "pin": "5"}])
    );

    // On labelled_bypass, pin 2 ("V-" -> "GND" or "VSS"/"VSSA") accepts AGND,
    // DGND, PGND, GNDA, and VSS return labels, while assigning pin 2 blocks.
    for (pin_name, label_name) in [
        ("GND", "AGND"),
        ("GND", "DGND"),
        ("GND", "PGND"),
        ("GND", "GNDA"),
        ("GND", "VSS"),
        ("VSS", "VSS"),
        ("VSSA", "AGND"),
        ("vss", "VSS"),
        ("Gnd", "AGND"),
    ] {
        let base = Sheet::fixture("labelled_bypass");
        let mut tree = base.tree.clone();
        edit_lib_pin(
            &mut tree,
            "Amplifier_Operational:MCP6001-OT",
            "2",
            pin_name,
            None,
        );
        let sheet = base.with_tree(tree);
        rename_net_on_sheet(&sheet, "MB_GND", label_name).await;
        let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
        let sheet = sheet.with_tree(saved);
        let req = labelled_bypass_request(&sheet, "5");
        let preview = sheet.serve(req.clone()).await;
        assert!(
            matches!(
                preview["status"].as_str(),
                Some("improved" | "grouping_adds_wire")
            ),
            "{pin_name}/{label_name}: {preview}"
        );
        let replay = sheet.replay(&preview["plan"]);
        let inv = Inventory::new(&replay).unwrap();
        assert_eq!(
            by_reference(&inv, "C2").pin("1").unwrap().drawn,
            by_reference(&inv, "U1").pin("5").unwrap().drawn
        );
        assert_eq!(replay.find_all("label"), sheet.tree.find_all("label"));
        let mut membership = req;
        membership["members"] = json!([]);
        membership.as_object_mut().unwrap().remove("assignments");
        let m = sheet.serve(membership).await;
        assert_eq!(m["suggestions"][0]["suggested"], false);
        assert_eq!(
            m["suggestions"][0]["anchor_pins"],
            json!([{"uuid": sheet.id("U1")["uuid"], "unit": 1, "reference": "U1", "pin": "5"}])
        );
        if pin_name == "GND" && label_name == "AGND" {
            let bad_assign = sheet.serve(labelled_bypass_request(&sheet, "2")).await;
            assert_eq!(bad_assign["status"], "blocked", "{bad_assign}");
            assert!(bad_assign["plan"].is_null());
            assert_eq!(
                bad_assign["blockers"],
                json!(["C2: the member does not reach the assigned pin"])
            );
        }
    }

    // Reversed capacitor pin order: rotate C2 180 deg so C2.1 is on AGND and C2.2 is on +3V3.
    let base = Sheet::fixture("labelled_bypass");
    let mut tree = base.tree.clone();
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "2",
        "GND",
        None,
    );
    let c2_uuid = base.id("C2")["uuid"].as_str().unwrap().to_owned();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let c2_node = items
        .iter_mut()
        .find(|n| n.find_str("uuid") == Some(&c2_uuid))
        .unwrap();
    poses::set_at(c2_node, (114.3, 68.58, 180.0)).unwrap();
    let sheet = base.with_tree(tree);
    rename_net_on_sheet(&sheet, "MB_GND", "AGND").await;
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    let sheet = sheet.with_tree(saved);
    let preview = sheet.serve(labelled_bypass_request(&sheet, "5")).await;
    assert!(
        matches!(
            preview["status"].as_str(),
            Some("improved" | "grouping_adds_wire")
        ),
        "reversed C2 pins: {preview}"
    );
    let replay = sheet.replay(&preview["plan"]);
    let inv = Inventory::new(&replay).unwrap();
    assert_eq!(
        by_reference(&inv, "C2").pin("2").unwrap().drawn,
        by_reference(&inv, "U1").pin("5").unwrap().drawn
    );
    assert_ne!(
        by_reference(&inv, "C2").pin("1").unwrap().drawn,
        by_reference(&inv, "U1").pin("5").unwrap().drawn
    );

    // Two consistent return power_in pins on AGND (pin 2 "GND", pin 3 "AGND") still preview.
    let base = Sheet::fixture("labelled_bypass");
    let mut tree = base.tree.clone();
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "2",
        "GND",
        None,
    );
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "3",
        "AGND",
        Some("power_in"),
    );
    let sheet = base.with_tree(tree);
    let signal = extract_labels(&sheet.tree)
        .into_iter()
        .find(|l| (l.x, l.y) == (116.84, 86.36))
        .unwrap();
    let del = Sheet::dispatch(
        "batch_delete",
        json!({"schematic": sheet.path, "uuids": [signal.uuid.unwrap()]}),
    )
    .await;
    assert_ne!(del["isError"], true, "{del}");
    let add = Sheet::dispatch(
        "batch_add_schematic_net_label",
        json!({
            "schematic": sheet.path,
            "labels": [{"net": "AGND", "x": signal.x, "y": signal.y, "rotation": 180}]
        }),
    )
    .await;
    assert_ne!(add["isError"], true, "{add}");
    rename_net_on_sheet(&sheet, "MB_GND", "AGND").await;
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    let sheet = sheet.with_tree(saved);
    let preview = sheet.serve(labelled_bypass_request(&sheet, "5")).await;
    assert!(
        matches!(
            preview["status"].as_str(),
            Some("improved" | "grouping_adds_wire")
        ),
        "two consistent return pins on AGND: {preview}"
    );
}

#[tokio::test]
async fn labelled_bypass_keeps_non_return_pin_blocked_on_unmatched_return_labels() {
    for label_name in ["AGND", "VSS"] {
        let sheet = Sheet::fixture("labelled_bypass");
        rename_net_on_sheet(&sheet, "MB_GND", label_name).await;
        let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
        let sheet = sheet.with_tree(saved);
        assert_labelled_bypass_blocked(
            sheet,
            "the bypass needs a labelled ground net reaching an anchor power input",
        )
        .await;
    }
}

#[tokio::test]
async fn labelled_bypass_rejects_ambiguous_return_evidence() {
    // 1. Both capacitor legs qualify as labelled returns (AGND/DGND via pin names).
    let base = Sheet::fixture("labelled_bypass");
    let mut tree = base.tree.clone();
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "5",
        "AGND",
        None,
    );
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "2",
        "DGND",
        None,
    );
    let sheet = base.with_tree(tree);
    rename_net_on_sheet(&sheet, "+3V3", "AGND").await;
    rename_net_on_sheet(&sheet, "MB_GND", "DGND").await;
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    assert_labelled_bypass_blocked(
        sheet.with_tree(saved),
        "the bypass needs one supply and one return net",
    )
    .await;

    // 1b. Both legs qualify via mixed evidence (label *_GND + pin-name GND).
    let base = Sheet::fixture("labelled_bypass");
    let mut tree = base.tree.clone();
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "2",
        "GND",
        None,
    );
    let sheet = base.with_tree(tree);
    rename_net_on_sheet(&sheet, "MB_GND", "AGND").await;
    rename_net_on_sheet(&sheet, "+3V3", "MB_GND").await;
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    assert_labelled_bypass_blocked(
        sheet.with_tree(saved),
        "the bypass needs one supply and one return net",
    )
    .await;

    // 2. Conflicting power_in pins on AGND in both pin orders so neither
    // first-wins nor last-wins passes.
    for (pin2_name, pin3_name) in [("GND", "VDD_AUX"), ("VDD_AUX", "GND")] {
        let base = Sheet::fixture("labelled_bypass");
        let mut tree = base.tree.clone();
        edit_lib_pin(
            &mut tree,
            "Amplifier_Operational:MCP6001-OT",
            "2",
            pin2_name,
            None,
        );
        edit_lib_pin(
            &mut tree,
            "Amplifier_Operational:MCP6001-OT",
            "3",
            pin3_name,
            Some("power_in"),
        );
        let sheet = base.with_tree(tree);
        let signal = extract_labels(&sheet.tree)
            .into_iter()
            .find(|l| (l.x, l.y) == (116.84, 86.36))
            .unwrap();
        let del = Sheet::dispatch(
            "batch_delete",
            json!({"schematic": sheet.path, "uuids": [signal.uuid.unwrap()]}),
        )
        .await;
        assert_ne!(del["isError"], true, "{del}");
        let add = Sheet::dispatch(
            "batch_add_schematic_net_label",
            json!({
                "schematic": sheet.path,
                "labels": [{"net": "AGND", "x": signal.x, "y": signal.y, "rotation": 180}]
            }),
        )
        .await;
        assert_ne!(add["isError"], true, "{add}");
        rename_net_on_sheet(&sheet, "MB_GND", "AGND").await;
        let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
        assert_labelled_bypass_blocked(
            sheet.with_tree(saved),
            "the bypass needs a labelled ground net reaching an anchor power input",
        )
        .await;
    }

    // 2b. Mixed power_in pins on AGND paired with a qualifying return net (MB_GND)
    // must still block rather than promoting AGND to a supply rail.
    // Test both C2 orientations so both (Return, Ambiguous) and (Ambiguous, Return)
    // leg pairs are exercised.
    for (pin2_name, pin3_name) in [("GND", "VDD_AUX"), ("VDD_AUX", "GND")] {
        for rotate_c2 in [false, true] {
            let base = Sheet::fixture("labelled_bypass");
            let mut tree = base.tree.clone();
            edit_lib_pin(
                &mut tree,
                "Amplifier_Operational:MCP6001-OT",
                "2",
                pin2_name,
                None,
            );
            edit_lib_pin(
                &mut tree,
                "Amplifier_Operational:MCP6001-OT",
                "3",
                pin3_name,
                Some("power_in"),
            );
            if rotate_c2 {
                let c2_uuid = base.id("C2")["uuid"].as_str().unwrap().to_owned();
                let SexpNode::List(items) = &mut tree else {
                    unreachable!()
                };
                let c2_node = items
                    .iter_mut()
                    .find(|n| n.find_str("uuid") == Some(&c2_uuid))
                    .unwrap();
                poses::set_at(c2_node, (114.3, 68.58, 180.0)).unwrap();
            }
            let sheet = base.with_tree(tree);
            let signal = extract_labels(&sheet.tree)
                .into_iter()
                .find(|l| (l.x, l.y) == (116.84, 86.36))
                .unwrap();
            let del = Sheet::dispatch(
                "batch_delete",
                json!({"schematic": sheet.path, "uuids": [signal.uuid.unwrap()]}),
            )
            .await;
            assert_ne!(del["isError"], true, "{del}");
            let add = Sheet::dispatch(
                "batch_add_schematic_net_label",
                json!({
                    "schematic": sheet.path,
                    "labels": [{"net": "AGND", "x": signal.x, "y": signal.y, "rotation": 180}]
                }),
            )
            .await;
            assert_ne!(add["isError"], true, "{add}");
            rename_net_on_sheet(&sheet, "MB_GND", "AGND").await;
            rename_net_on_sheet(&sheet, "+3V3", "MB_GND").await;
            let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
            assert_labelled_bypass_blocked(
                sheet.with_tree(saved),
                "the bypass needs a labelled ground net reaching an anchor power input",
            )
            .await;
        }
    }

    // 3. A return-named non-power_in pin ("GND" with electrical_type = "input") does not qualify.
    let base = Sheet::fixture("labelled_bypass");
    let mut tree = base.tree.clone();
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "3",
        "GND",
        None,
    );
    let sheet = base.with_tree(tree);
    let signal = extract_labels(&sheet.tree)
        .into_iter()
        .find(|l| (l.x, l.y) == (116.84, 86.36))
        .unwrap();
    let old_return = extract_labels(&sheet.tree)
        .into_iter()
        .find(|l| l.net == "MB_GND" && l.x == 124.46)
        .unwrap();
    let del = Sheet::dispatch(
        "batch_delete",
        json!({"schematic": sheet.path, "uuids": [signal.uuid.unwrap(), old_return.uuid.unwrap()]}),
    )
    .await;
    assert_ne!(del["isError"], true, "{del}");
    let add = Sheet::dispatch(
        "batch_add_schematic_net_label",
        json!({
            "schematic": sheet.path,
            "labels": [{"net": "AGND", "x": signal.x, "y": signal.y, "rotation": 180}]
        }),
    )
    .await;
    assert_ne!(add["isError"], true, "{add}");
    rename_net_on_sheet(&sheet, "MB_GND", "AGND").await;
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    assert_labelled_bypass_blocked(
        sheet.with_tree(saved),
        "the bypass needs a labelled ground net reaching an anchor power input",
    )
    .await;
}

#[tokio::test]
async fn labelled_bypass_blocked_cap_drawn_on_anchor_pin_is_not_suggested() {
    // Replay the AGND plan so C2 is wired to U1 (local = true via shared
    // drawn net roots), then rename pin 2 away from a return name so the
    // bypass becomes blocked. Without the `blocked_reason.is_none() &&` term
    // in `suggested`, this cap would be suggested. The membership preview
    // must report suggested: false with the blocker as the reason.
    let base = Sheet::fixture("labelled_bypass");
    let mut tree = base.tree.clone();
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "2",
        "GND",
        None,
    );
    let sheet = base.with_tree(tree);
    rename_net_on_sheet(&sheet, "MB_GND", "AGND").await;
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    let sheet = sheet.with_tree(saved);
    let preview = sheet.serve(labelled_bypass_request(&sheet, "5")).await;
    assert!(
        matches!(
            preview["status"].as_str(),
            Some("improved" | "grouping_adds_wire")
        ),
        "{preview}"
    );
    let replay = sheet.replay(&preview["plan"]);
    let sheet = sheet.with_tree(replay);
    // After replay, C2.1.drawn == U1.5.drawn (local = true).
    let inv = Inventory::new(&sheet.tree).unwrap();
    let c2_pin1 = by_reference(&inv, "C2").pin("1").unwrap();
    let u1_pin5 = by_reference(&inv, "U1").pin("5").unwrap();
    assert_eq!(
        c2_pin1.drawn, u1_pin5.drawn,
        "after replay C2.1 and U1.5 must share a drawn net root"
    );
    // Now rename pin 2 from "GND" to "VDD_AUX" (still power_in) so AGND no
    // longer has a return power_in and the bypass becomes blocked.
    let mut tree = sheet.tree.clone();
    edit_lib_pin(
        &mut tree,
        "Amplifier_Operational:MCP6001-OT",
        "2",
        "VDD_AUX",
        None,
    );
    let sheet = sheet.with_tree(tree);
    // Verify the bypass preview is now blocked.
    let preview = sheet.serve(labelled_bypass_request(&sheet, "5")).await;
    assert_eq!(preview["status"], "blocked", "{preview}");
    // Membership preview: C2 is drawn on U1 (local=true) but the bypass is
    // blocked, so suggested must be false with the blocker reason.
    let mut membership = labelled_bypass_request(&sheet, "5");
    membership["members"] = json!([]);
    membership.as_object_mut().unwrap().remove("assignments");
    let m = sheet.serve(membership).await;
    let suggestions = m["suggestions"].as_array().unwrap();
    let c2 = suggestions
        .iter()
        .find(|s| s["reference"] == "C2")
        .unwrap_or_else(|| panic!("C2 not in suggestions: {m}"));
    assert_eq!(c2["suggested"], false, "{m}");
    assert_eq!(
        c2["reason"], "the bypass needs a labelled ground net reaching an anchor power input",
        "{m}"
    );
}

#[tokio::test]
async fn membership_shorted_labelled_cap_is_not_treated_as_bypass() {
    // Short C2's two pins together with a wire so both land on one net.
    // The same-net guard in classify_labelled_bypass must return NotCandidate,
    // so the cap falls through to regular membership instead of being blocked
    // as a bypass.
    let sheet = Sheet::fixture("labelled_bypass");
    // C2.1 tip is at (114.3, 64.77), C2.2 tip at (114.3, 72.39).
    let result = Sheet::dispatch(
        "batch_add_wire",
        json!({
            "schematic": sheet.path,
            "wires": [{"x1": 114.3, "y1": 64.77, "x2": 114.3, "y2": 72.39}]
        }),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    let (_, saved) = read_saved_sheet(&sheet.path).unwrap();
    let sheet = sheet.with_tree(saved);
    // Membership preview: C2 should appear with a regular membership reason,
    // not a bypass blocker.
    let mut membership = labelled_bypass_request(&sheet, "5");
    membership["members"] = json!([]);
    membership.as_object_mut().unwrap().remove("assignments");
    let m = sheet.serve(membership).await;
    let suggestions = m["suggestions"].as_array().unwrap();
    let c2 = suggestions
        .iter()
        .find(|s| s["reference"] == "C2")
        .unwrap_or_else(|| panic!("C2 not in suggestions: {m}"));
    // The reason must NOT be a bypass blocker; it should be a regular
    // membership reason.
    let reason = c2["reason"].as_str().unwrap();
    assert!(
        !reason.contains("bypass") && !reason.contains("labelled ground net"),
        "C2 reason should not be a bypass blocker: {reason} in {m}"
    );
}

#[tokio::test]
async fn opamp_preview_is_an_improvement_without_writing() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let report = sheet.serve(args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    assert_eq!(report["comparison"]["verdict"], "improved");
    assert_eq!(
        report["plan"]["removed_power_symbol_uuids"],
        json!([sheet.id("#PWR06")["uuid"]])
    );
    assert_eq!(sheet.serve(args).await, report);
    let replay = sheet.replay(&report["plan"]);
    let compare = |tree: &SexpNode, side, raw: f64, effective: &str| {
        let wires = extract_wires(tree);
        let excluded = &report["comparison"]["excluded_supply_stubs"][side];
        let segments = excluded["segments"].as_array().unwrap();
        assert!(!segments.is_empty());
        let total: f64 = segments
            .iter()
            .map(|segment| {
                let segment: [inventory::Point; 2] =
                    serde_json::from_value(segment.clone()).unwrap();
                assert!(wires.iter().any(|wire| wire.ends() == segment));
                length(segment)
            })
            .sum();
        assert!((excluded["length_mm"].as_f64().unwrap() - total).abs() < 1e-6);
        let measured: f64 = wires.iter().map(|wire| wire.length()).sum();
        let ranked = report["comparison"][effective]["wire_length_mm"]
            .as_f64()
            .unwrap();
        assert!((measured - raw).abs() < 1e-6);
        assert!((ranked + total - measured).abs() < 1e-6);
    };
    compare(&sheet.tree, "baseline", 497.84, "baseline_score");
    compare(&replay, "candidate", 160.02, "score");
    let observed = Inventory::new(&replay).unwrap();
    let bounds = |reference| {
        let part = observed
            .parts
            .values()
            .find(|p| p.inst.reference == reference)
            .unwrap();
        symbol_geometry_for_instance(part.lib, &part.inst)
            .unwrap()
            .envelope()
            .unwrap()
    };
    let member_bounds = ["U1", "R1", "R2", "R3", "C1"].map(bounds);
    let left = member_bounds
        .iter()
        .map(|b| b.min_x)
        .reduce(f64::min)
        .unwrap();
    let right = member_bounds
        .iter()
        .map(|b| b.max_x)
        .reduce(f64::max)
        .unwrap();
    for gap in [left - bounds("J1").max_x, bounds("J2").min_x - right] {
        assert!((gap - 7.62).abs() <= 0.635 + 1e-6, "connector gap: {gap}");
    }
    sheet.export_fixture_pair(&replay);
    let replayed = sheet.with_tree(replay);
    let next = replayed.serve(replayed.opamp()).await;
    assert_eq!(next["status"], "unchanged", "{next}");
    assert!(next["plan"].is_null(), "{next}");
}

#[tokio::test]
async fn an_unplaced_body_style_does_not_change_the_preview() {
    let stock = Sheet::fixture("opamp_stage");
    let report = stock.serve(stock.opamp()).await;
    let source = with_unplaced_body_style(&std::fs::read_to_string(&stock.path).unwrap());
    let styled = Sheet::fixture("opamp_stage").with_tree(parse_sexp(&source).unwrap());
    let styled = styled.serve(styled.opamp()).await;
    assert_eq!(styled["status"], report["status"], "{styled}");
    assert_eq!(styled["plan"]["poses"], report["plan"]["poses"]);
}

#[tokio::test]
async fn a_member_whose_body_style_draws_nothing_blocks_the_preview() {
    let sheet = Sheet::fixture("opamp_stage");
    let source = std::fs::read_to_string(&sheet.path).unwrap();
    let at = source
        .find(sheet.id("R2")["uuid"].as_str().unwrap())
        .unwrap();
    let style = source[..at].rfind("(body_style 1)").unwrap();
    let source = format!(
        "{}(body_style 3){}",
        &source[..style],
        &source[style + 14..]
    );
    let sheet = sheet.with_tree(parse_sexp(&source).unwrap());
    let saved = std::fs::read(&sheet.path).unwrap();
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "blocked");
    assert_eq!(
        report["blockers"],
        json!(["R2: only two-pin passive supporting parts can be placed"])
    );
    assert_eq!(std::fs::read(&sheet.path).unwrap(), saved);
}

#[tokio::test]
async fn a_short_wire_outside_the_block_refuses_the_preview() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(parse_sexp(&format_wire(230.0, 180.0, 231.27, 180.0)).unwrap());
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("shorter than 2.54 mm"),
        "{report}"
    );
}

#[tokio::test]
async fn aliased_rail_names_do_not_make_a_private_supply_removable() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let supply = sheet.id("#PWR06")["uuid"].as_str().unwrap().to_owned();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let symbol = items
        .iter_mut()
        .find(|node| node.find_str("uuid") == Some(&supply))
        .unwrap();
    let SexpNode::List(children) = symbol else {
        unreachable!()
    };
    let property = children
        .iter_mut()
        .find(|node| {
            node.head() == Some("property")
                && node.get(1).and_then(SexpNode::as_str) == Some("Value")
        })
        .unwrap();
    let SexpNode::List(property) = property else {
        unreachable!()
    };
    property[2] = SexpNode::Str("ALIAS_5V".into());
    // The named graph now sees the same root. The two private drawn islands
    // still carry different supply values.
    items.push(parse_sexp(&format_wire(230.0, 180.0, 235.08, 180.0)).unwrap());
    for (name, x) in [("+5V", 230.0), ("ALIAS_5V", 235.08)] {
        items.push(parse_sexp(&format!(
            r#"(label "{name}" (at {x} 180 0) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )).unwrap());
    }
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("not a removable duplicate"),
        "{report}"
    );
}

#[tokio::test]
async fn a_power_flag_on_a_private_lead_is_not_a_removable_supply() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let supply = sheet.id("#PWR06")["uuid"].as_str().unwrap().to_owned();
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let tip = inventory.parts[supply.as_str()].pins[0].tip;
    let wire = inventory
        .wires
        .iter()
        .map(Wire::ends)
        .find(|ends| ends.contains(&tip))
        .unwrap();
    let (x, y) = ((wire[0].0 + wire[1].0) / 2.0, (wire[0].1 + wire[1].1) / 2.0);
    // Name the net with the label hit allowance without placing the anchor
    // on the exact redraw path. Only electrical type disqualifies the lead.
    let (x, y) = if wire[0].0 == wire[1].0 {
        (x + 0.0001, y)
    } else {
        (x, y + 0.0001)
    };
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let symbol = items
        .iter_mut()
        .find(|node| node.find_str("uuid") == Some(&supply))
        .unwrap();
    let SexpNode::List(children) = symbol else {
        unreachable!()
    };
    let lib_id = children
        .iter_mut()
        .find(|node| node.head() == Some("lib_id"))
        .unwrap();
    *lib_id = parse_sexp(r#"(lib_id "power:PWR_FLAG")"#).unwrap();
    items.push(parse_sexp(&format!(
        r#"(label "+5V" (at {x} {y} 0) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
    )).unwrap());
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("member supply does not have a private lead"),
        "{report}"
    );
}

#[tokio::test]
async fn a_fixed_wire_in_a_redrawn_island_cannot_be_replaced() {
    let (sheet, mut args) = with_output_connector_detour().await;
    args["members"] = json!([]);
    args["assignments"] = json!([]);
    let plan = sheet.serve(args.clone()).await;
    assert_eq!(plan["status"], "improved", "{plan}");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let request = Request::parse(&args).unwrap();
    let pairing = &request.connectors[0];
    let tip = inventory
        .symbol(pairing.connector)
        .unwrap()
        .pin(pairing.connector_pin)
        .unwrap()
        .tip;
    let wire = inventory
        .wires
        .iter()
        .find(|wire| wire.ends().contains(&tip))
        .unwrap();
    let id = wire.uuid.as_deref().unwrap();
    assert!(
        plan["plan"]["remove_wire_uuids"]
            .as_array()
            .unwrap()
            .contains(&json!(id))
    );
    args["fixed_uuids"] = json!([id]);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains(&format!("candidate would change fixed item {id}")),
        "{report}"
    );
}

#[tokio::test]
async fn locked_output_connector_refuses_an_overlong_run() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut args = sheet.opamp();
    args["fixed_uuids"] = json!([sheet.id("J2")["uuid"]]);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("fixed connector J2"),
        "{report}"
    );
}

#[tokio::test]
async fn named_rail_alone_is_not_a_drawn_connector_run() {
    let sheet = Sheet::fixture("ldo_enable");
    let report = sheet.serve(json!({
        "schematic": sheet.path,
        "anchor": sheet.id("U1"),
        "members": [],
        "connectors": [
            {"connector": sheet.id("J1"), "connector_pin": "1", "port": sheet.id("U1"), "port_pin": "1"}
        ]
    })).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"].to_string().contains("no drawn run"),
        "{report}"
    );
}

#[tokio::test]
async fn a_connector_on_the_correct_side_must_also_face_its_port() {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let j2 = inventory
        .parts
        .values()
        .find(|p| p.inst.reference == "J2")
        .unwrap();
    let pin = j2.pin("1").unwrap();
    let reversed = Pose::with_tip(
        j2,
        pin,
        pin.tip,
        (j2.inst.rotation + 180.0).rem_euclid(360.0),
    );
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let placed = items
        .iter_mut()
        .find(|n| n.find_str("uuid") == Some(j2.id.uuid))
        .unwrap();
    *placed = reversed.relocate(j2).unwrap();
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(json!({
        "schematic": sheet.path,
        "anchor": sheet.id("U1"),
        "members": [],
        "connectors": [
            {"connector": sheet.id("J2"), "connector_pin": "1", "port": sheet.id("U1"), "port_pin": "1"}
        ]
    })).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"].to_string().contains("J2 does not face"),
        "{report}"
    );
}

#[tokio::test]
async fn locked_connector_refuses_a_long_drawn_detour_between_close_tips() {
    let (sheet, mut args) = with_output_connector_detour().await;
    args["members"] = json!([]);
    args["assignments"] = json!([]);
    args["fixed_uuids"] = json!([sheet.id("J2")["uuid"]]);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"].to_string().contains("drawn run"),
        "{report}"
    );
}

async fn with_output_connector_detour() -> (Sheet, Value) {
    let sheet = Sheet::fixture("opamp_stage");
    let mut args = sheet.opamp();
    let report = sheet.serve(args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let mut tree = sheet.replay(&report["plan"]);
    let inventory = Inventory::new(&tree).unwrap();
    let reference = |name| {
        inventory
            .parts
            .values()
            .find(|p| p.inst.reference == name)
            .unwrap()
    };
    let start = reference("J2").pin("1").unwrap().tip;
    let end = reference("U1").pin("1").unwrap().tip;
    let wire = inventory
        .wires
        .iter()
        .find(|w| w.ends().contains(&start) && w.ends().contains(&end))
        .unwrap()
        .uuid
        .clone()
        .unwrap();
    assert!(span(start, end) < MAX_CONNECTOR_RUN);
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|item| item.find_str("uuid") != Some(&wire));
    let y = start.1 + 12.7;
    for [(x1, y1), (x2, y2)] in [
        [start, (start.0, y)],
        [(start.0, y), (end.0, y)],
        [(end.0, y), end],
    ] {
        items.push(parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
    }
    args["connectors"] = json!([args["connectors"][1]]);
    (sheet.with_tree(tree), args)
}

#[tokio::test]
async fn an_unlocked_connector_at_its_target_can_get_a_wire_only_repair() {
    let (sheet, mut args) = with_output_connector_detour().await;
    args["fixed_uuids"] = json!(["R1", "R2", "R3", "C1"].map(|r| sheet.id(r)["uuid"].clone()));
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "improved", "{report}");
    assert_eq!(report["plan"]["poses"], json!([]), "{report}");
    assert!(!report["plan"]["add_wires"].as_array().unwrap().is_empty());
    let replay = sheet.replay(&report["plan"]);
    let args = sheet.opamp();
    check_connector_runs(&replay, &Request::parse(&args).unwrap()).unwrap();
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let connector = inventory
        .symbol(Request::parse(&args).unwrap().connectors[1].connector)
        .unwrap();
    let labels = extract_labels(&sheet.tree);
    let topology = topology::Topology::new(&sheet.tree, &inventory, &labels);
    let ground = &topology.islands[&connector.pin("2").unwrap().drawn];
    for uuid in ground
        .wires
        .iter()
        .map(|w| w.uuid.as_deref().unwrap())
        .chain(
            sheet
                .tree
                .find_all("junction")
                .into_iter()
                .filter_map(|node| {
                    let (x, y, _) = copperpour_sexp::schematic::parse_at(node)?;
                    if ground.junctions.contains(&(x, y)) {
                        node.find_str("uuid")
                    } else {
                        None
                    }
                }),
        )
    {
        let object = |tree: &SexpNode| {
            tree.children()
                .into_iter()
                .flatten()
                .find(|node| node.find_str("uuid") == Some(uuid))
                .cloned()
        };
        assert_eq!(object(&sheet.tree), object(&replay), "{uuid}");
    }
}

#[tokio::test]
async fn wire_only_repair_does_not_join_a_separate_same_name_stub() {
    for offset in [0.0, 0.00004] {
        check_wire_only_repair_does_not_join_a_separate_same_name_stub(offset).await;
    }
}

async fn check_wire_only_repair_does_not_join_a_separate_same_name_stub(offset: f64) {
    let (sheet, mut args) = with_output_connector_detour().await;
    args["fixed_uuids"] = json!(["R1", "R2", "R3", "C1"].map(|r| sheet.id(r)["uuid"].clone()));
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let request = Request::parse(&args).unwrap();
    let pairing = &request.connectors[0];
    let pin = inventory
        .symbol(pairing.connector)
        .unwrap()
        .pin(pairing.connector_pin)
        .unwrap();
    let port = inventory
        .symbol(pairing.port)
        .unwrap()
        .pin(pairing.port_pin)
        .unwrap()
        .tip;
    let x = copperpour_sexp::geometry::round6((pin.tip.0 + port.0) / 2.0);
    let (_, y) = pin.tip;
    let tip = (x, y - 5.08);
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(parse_sexp(&format_wire(x, y + offset, tip.0, tip.1)).unwrap());
    for (x, y) in [pin.tip, tip] {
        items.push(parse_sexp(&format!(
            r#"(label "SIG" (at {x} {y} 90) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )).unwrap());
    }
    let sheet = sheet.with_tree(tree);
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let labels = extract_labels(&sheet.tree);
    let mut drawn =
        crate::tools::sch_connectivity::redraw_net_graph(&sheet.tree, &inventory.wires, &labels);
    let mut named =
        crate::tools::sch_connectivity::snapshot_net_graph(&sheet.tree, &inventory.wires);
    assert_ne!(drawn.root_at(x, y), drawn.root_at(port.0, port.1));
    assert_eq!(named.root_at(x, y), named.root_at(port.0, port.1));
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("join separate drawn islands"),
        "{report}"
    );
}

#[tokio::test]
async fn wire_only_repair_does_not_absorb_a_near_miss_label() {
    let (sheet, mut args) = with_output_connector_detour().await;
    args["fixed_uuids"] = json!(["R1", "R2", "R3", "C1"].map(|r| sheet.id(r)["uuid"].clone()));
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let request = Request::parse(&args).unwrap();
    let pairing = &request.connectors[0];
    let (x, y) = inventory
        .symbol(pairing.connector)
        .unwrap()
        .pin(pairing.connector_pin)
        .unwrap()
        .tip;
    let near = (x + 0.001, y + 5.08);
    let far = (x + 10.16, near.1);
    let stub = parse_sexp(&format_wire(near.0, near.1, far.0, far.1)).unwrap();
    let stub_id = stub.find_str("uuid").unwrap().to_owned();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(stub.clone());
    for (x, y) in [near, far] {
        items.push(parse_sexp(&format!(
            r#"(label "NEAR_MISS" (at {x} {y} 90) (effects (font (size 1.27 1.27)) (justify left bottom)))"#,
        )).unwrap());
    }
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(args).await;
    if report["status"] == "blocked" {
        assert!(report["plan"].is_null());
        return;
    }
    assert_eq!(report["status"], "improved", "{report}");
    let replay = sheet.replay(&report["plan"]);
    assert_eq!(
        replay
            .find_all("wire")
            .into_iter()
            .find(|node| node.find_str("uuid") == Some(&stub_id)),
        Some(&stub)
    );
    let labels = extract_labels(&replay);
    let wires = extract_wires(&replay);
    let mut drawn = crate::tools::sch_connectivity::redraw_net_graph(&replay, &wires, &labels);
    assert_ne!(drawn.root_at(x, y), drawn.root_at(near.0, near.1));
}

#[tokio::test]
async fn an_aligned_series_part_with_a_detour_is_not_already_placed() {
    let sheet = Sheet::fixture("opamp_stage");
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let mut tree = sheet.replay(&report["plan"]);
    let inventory = Inventory::new(&tree).unwrap();
    let part = |name| {
        inventory
            .parts
            .values()
            .find(|p| p.inst.reference == name)
            .unwrap()
    };
    let a = part("U1").pin("3").unwrap().tip;
    let b = part("R1").pin("2").unwrap().tip;
    let uuid = inventory
        .wires
        .iter()
        .find(|w| w.ends().contains(&a) && w.ends().contains(&b))
        .unwrap()
        .uuid
        .clone()
        .unwrap();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|n| n.find_str("uuid") != Some(&uuid));
    let y = a.1 - 5.08;
    for [(x1, y1), (x2, y2)] in [[a, (a.0, y)], [(a.0, y), (b.0, y)], [(b.0, y), b]] {
        items.push(parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
    }
    let sheet = sheet.with_tree(tree);
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [sheet.id("R1")]
        }))
        .await;
    assert_eq!(report["status"], "improved", "{report}");
    assert!(
        report["plan"]["add_wires"]
            .as_array()
            .unwrap()
            .iter()
            .any(|wire| {
                let [start, end]: [inventory::Point; 2] =
                    serde_json::from_value(wire.clone()).unwrap();
                start.1 == a.1 && end.1 == a.1 && [start, end].contains(&a)
            }),
        "{report}"
    );
}

#[tokio::test]
async fn an_explicit_shared_rail_assignment_can_be_a_wire_adding_tradeoff() {
    let sheet = Sheet::fixture("shared_rail");
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [sheet.id("C1")],
            "assignments": [{ "member": sheet.id("C1"), "anchor_pin": "5" }]
        }))
        .await;
    assert_eq!(report["status"], "grouping_adds_wire", "{report}");
    assert!(
        report["comparison"]["delta"]["wire_length_mm"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    assert!(
        report["plan"]["poses"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["uuid"] != sheet.id("C2")["uuid"])
    );
    assert_eq!(
        report["plan"]["removed_power_symbol_uuids"],
        json!([sheet.id("#PWR07")["uuid"]])
    );
    let replay = sheet.replay(&report["plan"]);
    sheet.export_fixture_pair(&replay);
}

#[tokio::test]
async fn a_clearer_wire_adding_group_is_not_a_cleanup() {
    let sheet = Sheet::fixture("shared_rail");
    let mut source = std::fs::read_to_string(&sheet.path).unwrap();
    let original = "(property \"Reference\" \"C1\"\n\t\t\t(at 145.415 128.27 0)";
    assert_eq!(source.matches(original).count(), 1);
    // Put only C1's Reference across its old ground lead. Moving C1 clears
    // the crossing, so the scorer improves even though the grouping adds wire.
    source = source.replacen(
        original,
        "(property \"Reference\" \"C1\"\n\t\t\t(at 143.5 135.89 0)",
        1,
    );
    let sheet = sheet.with_tree(parse_sexp(&source).unwrap());
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U1"), "members": [sheet.id("C1")],
            "assignments": [{ "member": sheet.id("C1"), "anchor_pin": "5" }]
        }))
        .await;
    assert_eq!(report["comparison"]["verdict"], "improved", "{report}");
    assert_eq!(report["comparison"]["delta"]["wire_field_overlap"], -1);
    assert!(
        report["comparison"]["delta"]["wire_length_mm"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    assert_eq!(report["status"], "grouping_adds_wire", "{report}");
    assert!(!report["plan"].is_null());
}

#[tokio::test]
async fn constrained_shared_rail_assignment_does_not_move_the_other_capacitor() {
    let sheet = Sheet::fixture("shared_rail");
    let report = sheet
        .serve(json!({
            "schematic": sheet.path, "anchor": sheet.id("U2"), "members": [sheet.id("C2")],
            "assignments": [{ "member": sheet.id("C2"), "anchor_pin": "5" }]
        }))
        .await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
}

fn ldo_request(sheet: &Sheet) -> Value {
    json!({
        "schematic": sheet.path,
        "anchor": sheet.id("U1"),
        "members": [sheet.id("R1"), sheet.id("C1"), sheet.id("C2")],
        "assignments": [
            {"member": sheet.id("C1"), "anchor_pin": "1"},
            {"member": sheet.id("C2"), "anchor_pin": "5"}
        ],
        "connectors": [
            {"connector": sheet.id("J2"), "connector_pin": "1", "port": sheet.id("U1"), "port_pin": "5"}
        ]
    })
}

#[test]
fn length_walk_turns_only_at_an_explicit_junction_on_an_unsplit_span() {
    let wires = [
        Wire {
            x1: 0.0,
            y1: 0.0,
            x2: 12.7,
            y2: 0.0,
            uuid: None,
        },
        Wire {
            x1: 7.62,
            y1: 0.0,
            x2: 7.62,
            y2: 5.08,
            uuid: None,
        },
    ];
    let mut island = topology::Island {
        wires: wires.iter().collect(),
        ..Default::default()
    };
    assert!(!island.reaches_within((0.0, 0.0), (7.62, 5.08), MAX_CONNECTOR_RUN));
    island.junctions.push((7.62, 0.0));
    assert!(island.reaches_within((0.0, 0.0), (7.62, 5.08), MAX_CONNECTOR_RUN));
    assert!(!island.reaches_within((0.0, 0.0), (7.62, 5.08), 10.16));
}

#[test]
fn length_walk_follows_a_physical_label_tap_but_not_matching_label_names() {
    let tree = parse_sexp(
        r#"(kicad_sch
            (label "SIG" (at 7.62 0 0))
            (label "SIG" (at 20.32 0 0)))"#,
    )
    .unwrap();
    let labels = extract_labels(&tree);
    assert_eq!(labels.len(), 2);
    let wires = [
        (0.0, 0.0, 12.7, 0.0),
        (7.62, 0.0, 7.62, 5.08),
        (20.32, 0.0, 20.32, 5.08),
    ]
    .map(|(x1, y1, x2, y2)| Wire {
        x1,
        y1,
        x2,
        y2,
        uuid: None,
    });
    let island = topology::Island {
        wires: wires.iter().collect(),
        terminals: labels.iter().map(topology::Terminal::Label).collect(),
        ..Default::default()
    };
    assert!(island.reaches_within((0.0, 0.0), (7.62, 5.08), MAX_CONNECTOR_RUN));
    assert!(!island.reaches_within((0.0, 0.0), (20.32, 5.08), f64::INFINITY));
}

#[tokio::test]
async fn a_label_off_the_wire_does_not_prove_a_drawn_run() {
    let sheet = Sheet::fixture("opamp_stage");
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let clean = sheet.replay(&report["plan"]);
    let mut probes = Vec::new();
    for (offset, should_reach) in [(0.0, true), (0.001, false), (0.00004, true)] {
        let mut tree = clean.clone();
        let SexpNode::List(items) = &mut tree else {
            unreachable!()
        };
        let y = 88.9 + offset;
        items.push(parse_sexp(&format_wire(138.43, y, 138.43, 83.82)).unwrap());
        items.push(
            parse_sexp(&format!(
                r#"(label "TOUCH_PROBE" (at 138.43 {y} 90)
            (effects (font (size 1.27 1.27)) (justify left bottom)))"#
            ))
            .unwrap(),
        );
        let inventory = Inventory::new(&tree).unwrap();
        let labels = extract_labels(&tree);
        let mut drawn =
            crate::tools::sch_connectivity::redraw_net_graph(&tree, &inventory.wires, &labels);
        let root = drawn.root_at(142.24, 88.9);
        assert_eq!(root == drawn.root_at(138.43, 83.82), should_reach);
        let topology = topology::Topology::new(&tree, &inventory, &labels);
        assert_eq!(
            topology.islands[&root].reaches_within(
                (142.24, 88.9),
                (138.43, 83.82),
                MAX_CONNECTOR_RUN
            ),
            should_reach
        );
        probes.push(tree);
    }
    let sheet = sheet.with_tree(probes.remove(0));
    sheet.export_named_fixture_pair(std::ffi::OsStr::new("label_tap_probe"), &probes[0]);
    sheet.export_named_fixture_pair(std::ffi::OsStr::new("rounded_label_tap_probe"), &probes[1]);
}

#[tokio::test]
async fn ldo_preview_groups_separate_local_supply_islands() {
    let sheet = Sheet::fixture("ldo_enable");
    let args = ldo_request(&sheet);
    let report = sheet.serve(args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    assert_eq!(
        report["plan"]["removed_power_symbol_uuids"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(
        report["plan"]["field_moves"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["uuid"] == sheet.id("U1")["uuid"])
    );
    assert_eq!(report["plan"]["no_connect_moves"], json!([]));
    assert!(
        report["plan"]["poses"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["uuid"] != sheet.id("U1")["uuid"] && p["uuid"] != sheet.id("J1")["uuid"])
    );
    let replay = sheet.replay(&report["plan"]);
    sheet.export_fixture_pair(&replay);
    let replayed = sheet.with_tree(replay);
    let next = replayed.serve(args).await;
    assert_eq!(next["status"], "unchanged", "{next}");
    assert!(next["plan"].is_null(), "{next}");
}

#[tokio::test]
async fn an_explicitly_fixed_anchor_keeps_its_fields() {
    let sheet = Sheet::fixture("ldo_enable");
    let mut args = ldo_request(&sheet);
    let anchor = args["anchor"]["uuid"].clone();
    args["fixed_uuids"] = json!([anchor]);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "improved", "{report}");
    assert!(
        report["plan"]["field_moves"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["uuid"] != anchor)
    );
}

#[tokio::test]
async fn placement_preview_preserves_the_other_stage() {
    let first = ["U1", "R1", "R2", "R3", "C1"];
    let second = ["U2", "R4", "R5", "R6", "C2"];
    for (stage, fixed) in [(first, second), (second, first)] {
        let sheet = Sheet::fixture("two_blocks");
        let [anchor, r1, r2, r3, bypass] = stage.map(|name| sheet.id(name));
        let locked = fixed.map(|name| sheet.id(name)["uuid"].clone());
        let request = json!({
            "schematic": sheet.path,
            "anchor": anchor,
            "members": [r1, r2, r3, bypass],
            "assignments": [{ "member": bypass, "anchor_pin": "5" }],
            "fixed_uuids": locked
        });
        let report = sheet.serve(request.clone()).await;
        assert!(
            matches!(
                report["status"].as_str(),
                Some("improved" | "grouping_adds_wire")
            ),
            "{report}"
        );
        let replay = sheet.replay(&report["plan"]);
        sheet.export_named_fixture_pair(
            std::ffi::OsStr::new(&format!("two_blocks_{}", stage[0])),
            &replay,
        );
        let replayed = sheet.with_tree(replay);
        let next = replayed.serve(request).await;
        assert_eq!(next["status"], "unchanged", "{next}");
        assert!(next["plan"].is_null());
    }
}

fn feedback_with_extra_resistor(in_series: bool) -> Sheet {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let part = |reference| {
        inventory
            .parts
            .values()
            .find(|p| p.inst.reference == reference)
            .unwrap()
    };
    let resistor = part("R2");
    let anchor = part("U1");
    let pose = Pose {
        x: 127.0,
        y: 111.76,
        rotation: 90.0,
    };
    let mut extra = pose.relocate(resistor).unwrap();
    let SexpNode::List(fields) = &mut extra else {
        unreachable!()
    };
    fields.retain(|field| field.head() != Some("uuid"));
    fields.push(parse_sexp(r#"(uuid "77600000-0000-4000-8000-000000000005")"#).unwrap());
    let reference = fields
        .iter_mut()
        .find(|field| field.get(1).and_then(SexpNode::as_str) == Some("Reference"))
        .unwrap();
    let SexpNode::List(atoms) = reference else {
        unreachable!()
    };
    atoms[2] = SexpNode::Str("R9".into());

    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(extra);
    let detached = if in_series {
        let out = anchor.pin("1").unwrap().net;
        let tip = resistor.pins.iter().find(|pin| pin.net == out).unwrap().tip;
        let wire = inventory
            .wires
            .iter()
            .find(|w| w.ends().contains(&tip))
            .unwrap();
        items.retain(|n| n.find_str("uuid") != wire.uuid.as_deref());
        Some(tip)
    } else {
        None
    };
    for (index, pin) in resistor.pins.iter().enumerate() {
        let start = pose.tip(resistor, pin);
        let end = if in_series && index == 0 {
            detached.unwrap()
        } else {
            let net = if in_series {
                anchor.pin("1").unwrap().net
            } else {
                pin.net
            };
            anchor
                .pins
                .iter()
                .find(|other| other.net == net)
                .unwrap()
                .tip
        };
        let bend = (end.0, start.1);
        for [(x1, y1), (x2, y2)] in [[start, bend], [bend, end]] {
            items.push(parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
        }
    }
    sheet.with_tree(tree)
}

#[tokio::test]
async fn a_parallel_feedback_leg_is_not_a_one_resistor_lane() {
    let sheet = feedback_with_extra_resistor(false);
    let report = sheet
        .serve(json!({
            "schematic": sheet.path,
            "anchor": sheet.id("U1"),
            "members": [sheet.id("R2")]
        }))
        .await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("parallel or multi-part feedback"),
        "{report}"
    );
}

#[tokio::test]
async fn a_two_resistor_feedback_path_is_not_classified_as_series_members() {
    let sheet = feedback_with_extra_resistor(true);
    let report = sheet
        .serve(json!({
            "schematic": sheet.path,
            "anchor": sheet.id("U1"),
            "members": [sheet.id("R2"), sheet.id("R9")]
        }))
        .await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("multi-part feedback path"),
        "{report}"
    );
}

#[tokio::test]
async fn matching_label_names_do_not_attach_a_feedback_or_shunt_leg() {
    for (reference, served_pin, expected) in [
        ("R2", "1", "feedback resistor has no drawn leg"),
        ("R3", "4", "shunt has no drawn leg"),
    ] {
        let sheet = Sheet::fixture("opamp_stage");
        let inventory = Inventory::new(&sheet.tree).unwrap();
        let anchor = inventory
            .parts
            .values()
            .find(|p| p.inst.reference == "U1")
            .unwrap();
        let member = inventory
            .parts
            .values()
            .find(|p| p.inst.reference == reference)
            .unwrap();
        let served = anchor.pin(served_pin).unwrap();
        let leg = member
            .pins
            .iter()
            .find(|pin| pin.net == served.net)
            .unwrap();
        let wire = inventory
            .wires
            .iter()
            .find(|w| w.ends().contains(&leg.tip))
            .unwrap();
        let mut tree = sheet.tree.clone();
        let SexpNode::List(items) = &mut tree else {
            unreachable!()
        };
        items.retain(|n| n.find_str("uuid") != wire.uuid.as_deref());
        for (x, y) in [leg.tip, served.tip] {
            items.push(
                parse_sexp(&format!(
                    r#"(label "SEPARATE" (at {x} {y} 0) (effects (font (size 1.27 1.27))))"#,
                ))
                .unwrap(),
            );
        }
        let sheet = sheet.with_tree(tree);
        let inventory = Inventory::new(&sheet.tree).unwrap();
        let anchor = inventory
            .parts
            .values()
            .find(|p| p.inst.reference == "U1")
            .unwrap();
        let member = inventory
            .parts
            .values()
            .find(|p| p.inst.reference == reference)
            .unwrap();
        let served = anchor.pin(served_pin).unwrap();
        let leg = member
            .pins
            .iter()
            .find(|pin| pin.net == served.net)
            .unwrap();
        assert_ne!(
            leg.drawn, served.drawn,
            "the matching labels must sit on separate drawn islands"
        );
        let report = sheet
            .serve(json!({
                "schematic": sheet.path,
                "anchor": sheet.id("U1"),
                "members": [sheet.id(reference)]
            }))
            .await;
        assert_eq!(report["status"], "blocked", "{report}");
        assert!(report["plan"].is_null());
        assert!(
            report["blockers"].to_string().contains(expected),
            "{report}"
        );
    }
}

#[test]
fn feedback_search_reserves_trials_for_both_sides_of_the_anchor() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = json!({ "anchor": sheet.id("U1"), "members": [sheet.id("R2")] });
    let request = Request::parse(&args).unwrap();
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let anchor = inventory.symbol(request.anchor).unwrap();
    let labels = extract_labels(&sheet.tree);
    let topology = topology::Topology::new(&sheet.tree, &inventory, &labels);
    let members = movable_parts(anchor, &inventory, &request).unwrap();
    let id = members[0].0.id.uuid;
    let below = (0..MAX_TRIALS / 2)
        .find_map(|trial| place(anchor, &inventory, &topology, &members, &request, trial).ok())
        .unwrap();
    let above = (MAX_TRIALS / 2..MAX_TRIALS)
        .find_map(|trial| place(anchor, &inventory, &topology, &members, &request, trial).ok())
        .unwrap();
    assert!(below.poses[id].y > anchor.inst.y);
    assert!(above.poses[id].y < anchor.inst.y);
}

#[tokio::test]
async fn feedback_does_not_trade_a_fixed_note_for_new_wire_hazards() {
    let sheet = Sheet::fixture("opamp_stage");
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let mut tree = sheet.replay(&report["plan"]);
    // Give the lower lane a detour so the upper lane would save wire.
    // The fixed note rules out the original lane, but the upper lane
    // adds a crossing and runs too close to a symbol body.
    let inventory = Inventory::new(&tree).unwrap();
    let resistor = inventory
        .parts
        .values()
        .find(|p| p.inst.reference == "R2")
        .unwrap();
    let output = resistor.pin("2").unwrap().tip;
    let wire = inventory
        .wires
        .iter()
        .find(|w| w.ends().contains(&output) && w.y1 == w.y2)
        .unwrap();
    let id = wire.uuid.clone().unwrap();
    let [a, b] = wire.ends();
    let uuid = "77600000-0000-4000-8000-000000000007";
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|node| node.find_str("uuid") != Some(&id));
    let y = a.1 + 20.32;
    for [(x1, y1), (x2, y2)] in [[a, (a.0, y)], [(a.0, y), (b.0, y)], [(b.0, y), b]] {
        items.push(parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
    }
    items.push(
        parse_sexp(&format!(
            r#"(text "Keep clear" (at 131.445 98.6 0)
           (effects (font (size 1.27 1.27))) (uuid "{uuid}"))"#,
        ))
        .unwrap(),
    );
    let sheet = sheet.with_tree(tree);
    let result = sheet
        .serve(json!({
            "schematic": sheet.path,
            "anchor": sheet.id("U1"),
            "members": [sheet.id("R2")],
            "fixed_uuids": [uuid]
        }))
        .await;
    assert_eq!(result["status"], "not_improved", "{result}");
    assert!(result["plan"].is_null(), "{result}");
    let delta = &result["comparison"]["delta"];
    assert_eq!(delta["wire_length_mm"], -33.02, "{result}");
    assert_eq!(delta["undotted_wire_crossings"], 1, "{result}");
    assert_eq!(delta["wire_symbol_clearance"], 1, "{result}");
}

#[tokio::test]
async fn feedback_uses_the_other_lane_when_a_fixed_note_blocks_its_lane() {
    let sheet = Sheet::fixture("opamp_stage");
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let anchor = by_reference(&inventory, "U1");
    let center = anchor.inst.y;
    // A lane above U1 would cross U1.3's wire. Without it, both lanes are
    // clear and only the fixed note decides between them. R3 moves too, so
    // the inverting net is redrawn beside U1 rather than around R3.
    let plus = anchor.pin("3").unwrap().tip;
    let wire = inventory
        .wires
        .iter()
        .find(|w| w.ends().contains(&plus))
        .unwrap();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|node| node.find_str("uuid") != wire.uuid.as_deref());
    let sheet = sheet.with_tree(tree);
    let feedback = sheet.id("R2");
    let mut request = json!({
        "schematic": sheet.path,
        "anchor": sheet.id("U1"),
        "members": [feedback, sheet.id("R3")]
    });
    let pose = |report: &Value| {
        let pose = report["plan"]["poses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|pose| pose["uuid"] == feedback["uuid"])
            .unwrap();
        (pose["x"].as_f64().unwrap(), pose["y"].as_f64().unwrap())
    };
    let open = sheet.serve(request.clone()).await;
    assert_eq!(open["status"], "improved", "{open}");
    let (x, y) = pose(&open);
    assert!(y > center, "{open}");

    let note = "77600000-0000-4000-8000-000000000008";
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(
        parse_sexp(&format!(
            r#"(text "Keep clear" (at {x} {y} 0)
           (effects (font (size 1.27 1.27))) (uuid "{note}"))"#,
        ))
        .unwrap(),
    );
    let sheet = sheet.with_tree(tree);
    request["fixed_uuids"] = json!([note]);
    let result = sheet.serve(request).await;
    assert_eq!(result["status"], "improved", "{result}");
    assert!(pose(&result).1 < center, "{result}");
    let score = |tree| super::super::sch_layout_score::measure(tree, Default::default());
    let replay = sheet.replay(&result["plan"]);
    assert_eq!(
        score(&replay).added_wire_hazard(&score(&sheet.tree)),
        None,
        "{result}"
    );
}

#[tokio::test]
async fn fixed_note_cannot_be_moved_to_make_room() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let uuid = "77600000-0000-4000-8000-000000000001";
    items.push(
        parse_sexp(&format!(
            r#"(text "FIXED  CLEARANCE  PROBE" (at 112 88.9 0)
        (effects (font (size 15 15))) (uuid "{uuid}"))"#
        ))
        .unwrap(),
    );
    let sheet = sheet.with_tree(tree);
    let mut args = sheet.opamp();
    args["fixed_uuids"] = json!([uuid]);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
}

#[tokio::test]
async fn unreadable_note_geometry_refuses_instead_of_assuming_clearance() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let uuid = "77600000-0000-4000-8000-000000000002";
    items.push(
        parse_sexp(&format!(
            r#"(text "A note of unknown extent" (at 50.8 22.86 0) (uuid "{uuid}"))"#
        ))
        .unwrap(),
    );
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(report["blockers"].to_string().contains(uuid), "{report}");
}

#[tokio::test]
async fn note_clearance_can_move_only_the_selected_note() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let note = "77600000-0000-4000-8000-000000000003";
    let peer = "77600000-0000-4000-8000-000000000004";
    for (uuid, x, y) in [(note, 77.47, 60.96), (peer, 52.07, 44.45)] {
        items.push(
            parse_sexp(&format!(
                r#"(text "Note" (at {x} {y} 0) (effects (font (size 1.27 1.27))) (uuid "{uuid}"))"#
            ))
            .unwrap(),
        );
    }
    let sheet = sheet.with_tree(tree);
    let mut args = sheet.opamp();
    let unselected = sheet.serve(args.clone()).await;
    assert_eq!(unselected["status"], "blocked", "{unselected}");
    assert!(unselected["plan"].is_null());
    args["note_uuids"] = json!([note]);
    let selected = sheet.serve(args).await;
    assert_eq!(selected["status"], "improved", "{selected}");
    let moves = selected["plan"]["note_moves"].as_array().unwrap();
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0]["uuid"], note);
}

fn with_fixed_reference_crossing(sheet: Sheet) -> Sheet {
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let uuid = sheet.id("J3")["uuid"].as_str().unwrap().to_owned();
    let symbol = items
        .iter_mut()
        .find(|s| s.find_str("uuid") == Some(&uuid))
        .unwrap();
    let SexpNode::List(fields) = symbol else {
        unreachable!()
    };
    let reference = fields
        .iter_mut()
        .find(|f| {
            f.head() == Some("property") && f.get(1).and_then(SexpNode::as_str) == Some("Reference")
        })
        .unwrap();
    // The fixed power-entry wire runs from (71.12, 60.96) to (83.82, 60.96).
    poses::set_at(reference, (77.47, 60.96, 0.0)).unwrap();
    sheet.with_tree(tree)
}

#[tokio::test]
async fn a_wire_crossing_an_unselected_reference_outside_the_block_refuses_the_preview() {
    let sheet = with_fixed_reference_crossing(Sheet::fixture("opamp_stage"));
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("wire_field_overlap"),
        "{report}"
    );
}

#[tokio::test]
async fn an_already_placed_block_still_checks_clearance() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let report = sheet.serve(args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let replay = sheet.replay(&report["plan"]);
    let sheet = sheet.with_tree(replay);
    let no_change = sheet.serve(args.clone()).await;
    assert_eq!(no_change["status"], "unchanged", "{no_change}");
    let sheet = with_fixed_reference_crossing(sheet);
    let report = sheet.serve(args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("wire_field_overlap"),
        "{report}"
    );
}

#[tokio::test]
async fn a_netclass_directive_on_a_rebuilt_island_refuses_without_touching_the_sheet() {
    let sheet = Sheet::fixture("opamp_stage");
    let source = include_str!(
        "../../../../copperpour-core/tests/fixtures/rigid_block_move_kicad10.kicad_sch"
    );
    let existing = parse_sexp(source).unwrap();
    let mut directive = existing.find("netclass_flag").unwrap().clone();
    poses::set_at(&mut directive, (71.12, 127.0, 0.0)).unwrap();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(directive);
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("net-class directive"),
        "{report}"
    );
}

#[test]
fn only_verified_power_leads_are_discounted() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(parse_sexp(&format_wire(50.8, 60.96, 53.34, 60.96)).unwrap());
    let inventory = Inventory::new(&tree).unwrap();
    let ids = mandatory_stubs(&tree, &inventory);
    let wire_at = |a, b| {
        inventory
            .wires
            .iter()
            .find(|w| {
                let ends = w.ends();
                ends.contains(&a) && ends.contains(&b)
            })
            .unwrap()
            .uuid
            .as_ref()
            .unwrap()
    };
    assert!(ids.contains(wire_at((124.46, 81.28), (124.46, 78.74))));
    assert!(!ids.contains(wire_at((63.5, 63.5), (71.12, 63.5))));
    assert!(!ids.contains(wire_at((50.8, 60.96), (53.34, 60.96))));
}

#[test]
fn custom_rail_route_refuses_to_pick_up_an_unrelated_label() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let request = Request::parse(&args).unwrap();
    let inventory = Inventory::new(&sheet.tree).unwrap();
    let anchor = inventory.symbol(request.anchor).unwrap();
    let labels = extract_labels(&sheet.tree);
    let topology = topology::Topology::new(&sheet.tree, &inventory, &labels);
    let members = movable_parts(anchor, &inventory, &request).unwrap();
    let changes = (0..MAX_TRIALS)
        .find_map(|trial| {
            let changes = place(anchor, &inventory, &topology, &members, &request, trial).ok()?;
            candidate::build(
                &sheet.tree,
                &inventory,
                &topology,
                &changes,
                Default::default(),
            )
            .ok()?;
            Some(changes)
        })
        .expect("at least one baseline trial can route");
    let [a, b] = changes.rail_routes.values().next().unwrap()[0];
    let at = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    assert!(
        !inventory
            .wires
            .iter()
            .any(|w| topology::on_wire(at, w.ends()))
    );
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(
        parse_sexp(&format!(
            r#"(label "DO_NOT_JOIN" (at {} {} 0) (effects (font (size 1.27 1.27))))"#,
            at.0, at.1,
        ))
        .unwrap(),
    );
    let inventory = Inventory::new(&tree).unwrap();
    let labels = extract_labels(&tree);
    let topology = topology::Topology::new(&tree, &inventory, &labels);
    let error =
        candidate::build(&tree, &inventory, &topology, &changes, Default::default()).unwrap_err();
    assert!(
        error.contains("local rail route would join label DO_NOT_JOIN"),
        "{error}"
    );
}

#[tokio::test]
async fn bypass_can_use_an_existing_rail_tee_without_redrawing_its_branch() {
    let sheet = Sheet::fixture("opamp_stage");
    let mut tree = sheet.tree.clone();
    let supply = sheet.id("#PWR01");
    let original_wire = extract_wires(&tree)
        .into_iter()
        .find(|wire| {
            wire.ends().contains(&(124.46, 81.28)) && wire.ends().contains(&(124.46, 78.74))
        })
        .unwrap()
        .uuid
        .unwrap();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let symbol = items
        .iter_mut()
        .find(|node| node.find_str("uuid") == supply["uuid"].as_str())
        .unwrap();
    let SexpNode::List(fields) = symbol else {
        unreachable!()
    };
    for field in fields
        .iter_mut()
        .filter(|node| node.head() == Some("property"))
    {
        if let Some((x, y, angle)) = copperpour_sexp::schematic::parse_at(field) {
            poses::set_at(field, (x, y - 5.08, angle)).unwrap();
        }
    }
    poses::set_at(symbol, (124.46, 73.66, 0.0)).unwrap();
    let branch = parse_sexp(&format_wire(124.46, 78.74, 116.84, 78.74)).unwrap();
    let branch_uuid = branch.find_str("uuid").unwrap().to_owned();
    items.extend([
        branch,
        parse_sexp(&format_wire(124.46, 78.74, 124.46, 73.66)).unwrap(),
        parse_sexp(&format_junction(124.46, 78.74)).unwrap(),
        parse_sexp(
            r#"(label "SUPPLY_ALIAS" (at 116.84 78.74 180)
            (effects (font (size 1.27 1.27)) (justify right bottom))
            (uuid "77600000-0000-4000-8000-000000000006"))"#,
        )
        .unwrap(),
    ]);
    let sheet = sheet.with_tree(tree);
    let report = sheet.serve(sheet.opamp()).await;
    assert_eq!(report["status"], "improved", "{report}");
    assert_eq!(
        report["plan"]["removed_power_symbol_uuids"],
        json!([sheet.id("#PWR06")["uuid"]])
    );
    let removed = report["plan"]["remove_wire_uuids"].as_array().unwrap();
    assert!(
        !removed
            .iter()
            .any(|id| id == &branch_uuid || id == &original_wire)
    );
}

#[test]
fn the_preservation_gate_requires_the_removal_uuid_even_on_a_good_drawing() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let request = Request::parse(&args).unwrap();
    let (_, status, reasons, _, plan) = preview(&sheet.tree, &request, Default::default()).unwrap();
    assert_eq!(status, "improved", "{reasons:?}");
    let after = sheet.replay(&plan);
    let removed = vec![sheet.id("#PWR06")["uuid"].as_str().unwrap().to_owned()];
    assert!(accept_candidate(&sheet.tree, &after, &removed, Default::default()).is_ok());
    let Err(reasons) = accept_candidate(&sheet.tree, &after, &[], Default::default()) else {
        panic!("the same candidate passed without declaring the removed supply");
    };
    assert!(
        reasons.iter().any(|why| why.contains(&removed[0])),
        "{reasons:?}"
    );
}

#[test]
fn the_preservation_gate_rejects_a_severed_bypass_even_with_the_correct_removal_uuid() {
    let sheet = Sheet::fixture("opamp_stage");
    let args = sheet.opamp();
    let (_, status, reasons, _, plan) = preview(
        &sheet.tree,
        &Request::parse(&args).unwrap(),
        Default::default(),
    )
    .unwrap();
    assert_eq!(status, "improved", "{reasons:?}");
    let mut after = sheet.replay(&plan);
    let inventory = Inventory::new(&after).unwrap();
    let cap = inventory
        .parts
        .values()
        .find(|p| p.inst.reference == "C1")
        .unwrap();
    let tip = cap.pin("1").unwrap().tip;
    let branch = inventory
        .wires
        .iter()
        .find(|wire| wire.ends().contains(&tip))
        .unwrap()
        .uuid
        .clone()
        .unwrap();
    let SexpNode::List(items) = &mut after else {
        unreachable!()
    };
    items.retain(|node| node.find_str("uuid") != Some(&branch));
    let removed: Vec<String> =
        serde_json::from_value(plan["removed_power_symbol_uuids"].clone()).unwrap();
    let Err(blockers) = accept_candidate(&sheet.tree, &after, &removed, Default::default()) else {
        panic!("the preview accepted a severed supply branch");
    };
    assert!(
        blockers.iter().any(|why| why.contains("C1")),
        "{blockers:?}"
    );
}
