use super::super::tests::Sheet;
use super::*;
use crate::tools::sch_analysis::{OVERLAP_TOLERANCE, overlap_findings};
use crate::tools::sch_block_placement::poses::MIN_WIRE;
use crate::tools::sch_pin_contacts::pin_contact_findings;
use copperpour_sexp::geometry::round6;
use copperpour_sexp::schematic::{extract_wires, parse_at};

const TWO_BLOCKS_SHA256: &str = "0998d47284a5b637a2d120631f72ce841443f4d96a58dd980459e6f44c49870f";

fn checked_two_blocks() -> Sheet {
    let sheet = Sheet::fixture("two_blocks");
    assert_eq!(
        crate::hex::sha256_hex(&std::fs::read(&sheet.path).unwrap()),
        TWO_BLOCKS_SHA256
    );
    sheet
}

#[tokio::test]
async fn block_order_refuses_bus_geometry() {
    let sheet = Sheet::fixture("two_blocks");
    let args = request(&sheet);
    let bus = copperpour_sexp::parse_sexp(include_str!(
        "../../../../../copperpour-core/tests/fixtures/bus_connectivity_kicad10.kicad_sch"
    ))
    .unwrap();
    assert!(bus.find("bus").is_some());
    let report = served(&sheet.with_tree(bus), args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert_eq!(
        report["blockers"],
        json!(["block placement requires a sheet without buses or child sheets"])
    );
}

#[tokio::test]
async fn block_order_refuses_an_unmeasurable_item_on_the_sheet() {
    let sheet = checked_two_blocks();
    let source = copperpour_sexp::parse_sexp(include_str!(
        "../../../../../copperpour-core/tests/fixtures/layout_properties_kicad10/net-name/before/sparse.kicad_sch"
    ))
    .unwrap();
    let mut directive = source.find("netclass_flag").unwrap().clone();
    trial::translate_item(&mut directive, (134.62, 63.5)).unwrap();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(directive);
    let args = request(&sheet);
    let report = served(&sheet.with_tree(tree), args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("cannot measure netclass_flag"),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_refuses_missing_and_duplicate_targets() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    args["blocks"][0]["anchor"]["uuid"] = json!("2a724d09-55ac-43bc-9ba9-58d49279543d");
    let (reply, body) = sheet.call_as("preview_block_order", args).await;
    assert_eq!(reply["isError"], true, "{reply}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert!(!body.as_object().unwrap().contains_key("plan"));

    let mut args = request(&sheet);
    args["blocks"][0]["members"]
        .as_array_mut()
        .unwrap()
        .push(sheet.id("U1"));
    let (reply, body) = sheet.call_as("preview_block_order", args).await;
    assert_eq!(reply["isError"], true, "{reply}");
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "blocks[1].anchor");
}

#[tokio::test]
async fn block_order_needs_a_declared_series_member_but_can_infer_connector_sides() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    for connector in args["connectors"].as_array_mut().unwrap() {
        connector.as_object_mut().unwrap().remove("role");
    }
    let inferred = served(&sheet, args.clone()).await;
    assert_eq!(inferred, served(&sheet, request(&sheet)).await);
    args["blocks"][0]["series_members"] = json!([]);
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"].to_string().contains("unclear direction"),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_will_not_reverse_an_edge_to_match_a_declared_connector_side() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    args["connectors"][1]["role"] = json!("output");
    let report = served(&sheet, args).await;
    assert_blocked(&report, "unclear signal direction on U1, J1");
}

#[tokio::test]
async fn block_order_refuses_an_unselected_symbol_on_a_signal_boundary() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    let r5 = sheet.id("R5");
    args["blocks"][0]["members"]
        .as_array_mut()
        .unwrap()
        .retain(|member| member != &r5);
    let report = served(&sheet, args).await;
    assert_blocked(
        &report,
        "signal on U2, J2 has an attachment on an unselected symbol",
    );
}

#[tokio::test]
async fn block_order_refuses_a_mixed_use_connector_without_a_role() {
    let sheet = checked_two_blocks();
    let mut args = request(&sheet);
    args["connectors"][0]
        .as_object_mut()
        .unwrap()
        .remove("role");
    args["connectors"][0]["power_symbols"] = json!([]);

    // Keep J2.1 receiving from U2.1. Disconnect J2.2 from ground and
    // connect it to U2.4, so it would need to drive a different signal.
    let mut tree = sheet.tree.clone();
    let ground = sheet.id("#PWR012");
    let u2_input = selected_pin_tip(&sheet, "U2", "4");
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|item| item.find_str("uuid") != ground["uuid"].as_str());
    add_label_pair(items, "RETURN", [(236.22, 93.98), u2_input]);
    let report = served(&sheet.with_tree(tree), args).await;
    assert_blocked(
        &report,
        "J2 has mixed signal directions; declare its intended connector role",
    );
}

#[tokio::test]
async fn block_order_refuses_a_selected_power_connector_with_no_forward_link() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    args["connectors"]
        .as_array_mut()
        .unwrap()
        .push(json!({"symbol": sheet.id("J3")}));
    let report = served(&sheet, args).await;
    assert_eq!(report["edges"].as_array().unwrap().len(), 3);
    assert_blocked(&report, "no forward signal link for J3");
}

#[tokio::test]
async fn block_order_refuses_two_ports_on_the_same_side_of_a_boundary() {
    let sheet = checked_two_blocks();
    let mut args = request(&sheet);
    args["blocks"][0]["series_members"] = json!([]);

    // R4 still puts U2's block on the root, but only U1 has projected
    // ports there. A driver and receiver inside U1 do not make an edge.
    let u1_output = selected_pin_tip(&sheet, "U1", "1");
    let u1_feedback = selected_pin_tip(&sheet, "U1", "4");
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    add_label_pair(items, "SHORTED_FEEDBACK", [u1_output, u1_feedback]);
    let report = served(&sheet.with_tree(tree), args).await;
    assert_blocked(
        &report,
        "signal on U2, U1 needs one unambiguous port per node and at most one series resistor",
    );
}

#[tokio::test]
async fn block_order_requires_one_drawn_island_per_boundary() {
    let sheet = checked_two_blocks();
    let args = request(&sheet);
    let cut = [(116.84, 88.9), (116.84, 129.54)];
    let id = extract_wires(&sheet.tree)
        .into_iter()
        .find(|wire| wire.ends() == cut)
        .unwrap()
        .uuid
        .unwrap();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|item| item.find_str("uuid") != Some(id.as_str()));
    add_label_pair(items, "OUTPUT", cut);
    let report = served(&sheet.with_tree(tree), args).await;
    assert_eq!(report["edges"].as_array().unwrap().len(), 3);
    assert_blocked(&report, "U2 to J2 has no single drawn boundary island");
}

fn selected_pin_tip(sheet: &Sheet, reference: &str, pin: &str) -> (f64, f64) {
    let id = sheet.id(reference);
    let inventory = Inventory::new(&sheet.tree).unwrap();
    inventory
        .symbol(SymbolId::deserialize(&id).unwrap())
        .unwrap()
        .pin(pin)
        .unwrap()
        .tip
}

fn add_label_pair(items: &mut Vec<SexpNode>, name: &str, points: [(f64, f64); 2]) {
    for (x, y) in points {
        let label = copperpour_sexp::schematic::format_net_label(name, x, y, 0.0);
        items.push(copperpour_sexp::parse_sexp(&label).unwrap());
    }
}

#[tokio::test]
async fn block_order_looks_through_a_driving_series_resistor() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    let r4 = sheet.id("R4");
    args["blocks"][0]["members"]
        .as_array_mut()
        .unwrap()
        .retain(|member| member != &r4);
    args["blocks"][0]["series_members"] = json!([]);
    for key in ["members", "series_members"] {
        args["blocks"][1][key]
            .as_array_mut()
            .unwrap()
            .push(r4.clone());
    }
    let report = served(&sheet, args).await;
    let edges = report["edges"].as_array().unwrap();
    assert!(
        edges.iter().any(|edge| {
            edge["from_reference"] == "U1"
                && edge["to_reference"] == "U2"
                && edge["from_boundary"] == json!({"symbol": r4, "pin": "2"})
        }),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_packs_to_the_left_of_a_locked_stage() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    args["blocks"][0]["locked"] = json!(true);
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "improved", "{report}");
    let nodes = report["nodes"].as_array().unwrap();
    let node = |reference| {
        nodes
            .iter()
            .find(|node| node["reference"] == reference)
            .unwrap()
    };
    assert_eq!(node("U2")["after_mm"], node("U2")["before_mm"]);
    assert_ne!(node("J1")["after_mm"], node("J1")["before_mm"]);
    for (left, right) in [("J1", "U1"), ("U1", "U2")] {
        assert!(
            node(right)["after_mm"]["x_min"].as_f64().unwrap()
                - node(left)["after_mm"]["x_max"].as_f64().unwrap()
                >= 7.62
        );
    }
}

#[tokio::test]
async fn block_order_refuses_to_leave_an_unselected_power_stub_behind() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    args["connectors"][0]["power_symbols"] = json!([]);
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("J2 has a drawn connection outside its block"),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_tries_the_elbow_that_does_not_join_the_output_ground() {
    use copperpour_sexp::schematic::format_wire;

    let sheet = checked_two_blocks();
    let mut args = request(&sheet);
    let report = served(&sheet, args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let mut tree = apply_for_test(&sheet, &report["plan"]);
    let connector = sheet.id("J2");
    let ground = sheet.id("#PWR012");
    let boundary = [(142.24, 91.44), (157.48, 91.44)];
    let ground_stub = [(157.48, 93.98), (157.48, 96.52)];
    let [old_boundary, old_ground] = [boundary, ground_stub].map(|leg| {
        extract_wires(&tree)
            .into_iter()
            .find(|wire| wire.ends() == leg || wire.ends() == [leg[1], leg[0]])
            .unwrap()
            .uuid
            .unwrap()
    });
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|node| node.find_str("uuid") != Some(old_boundary.as_str()));
    for node in items.iter_mut().filter(|node| {
        let id = node.find_str("uuid");
        id == connector["uuid"].as_str()
            || id == ground["uuid"].as_str()
            || id == Some(old_ground.as_str())
    }) {
        trial::translate_item(node, (0.0, -2.54)).unwrap();
    }
    // The existing detour clears the connector ground. Its horizontal-first
    // replacement would end the first leg directly on J2's ground pin.
    let detour = [
        boundary[0],
        (149.86, 91.44),
        (149.86, 80.01),
        (154.94, 80.01),
        (154.94, 88.9),
        (157.48, 88.9),
    ];
    for pair in detour.windows(2) {
        items.push(
            copperpour_sexp::parse_sexp(&format_wire(pair[0].0, pair[0].1, pair[1].0, pair[1].1))
                .unwrap(),
        );
    }
    args["connectors"][0]["locked"] = json!(true);
    let report = served(&sheet.with_tree(tree), args).await;
    assert_eq!(report["status"], "improved", "{report}");
    let route = report["plan"]["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|route| route["to_symbol"] == connector)
        .unwrap();
    assert_eq!(route["span_mm"], 17.78);
    assert_eq!(route["drawn_length_mm"], 17.78);
    assert_eq!(
        route["segments_mm"],
        json!([
            [[142.24, 91.44], [142.24, 88.9]],
            [[142.24, 88.9], [157.48, 88.9]],
        ])
    );
}

#[tokio::test]
async fn block_order_refuses_a_signal_reaching_three_nodes() {
    let sheet = checked_two_blocks();
    let mut args = request(&sheet);
    let tap = sheet.id("R2");
    let blocks = args["blocks"].as_array_mut().unwrap();
    blocks[1]["members"]
        .as_array_mut()
        .unwrap()
        .retain(|member| member != &tap);
    blocks.push(json!({"anchor": tap, "members": []}));
    // Keep R2's tap on the output. Remove its other lead so the fixture
    // exercises the three-node root without adding a separate unclear edge.
    let uid = extract_wires(&sheet.tree)
        .into_iter()
        .find(|wire| ((wire.x1, wire.y1), (wire.x2, wire.y2)) == ((165.1, 106.68), (165.1, 91.44)))
        .unwrap()
        .uuid
        .unwrap();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|item| item.find_str("uuid") != Some(uid.as_str()));
    let sheet = sheet.with_tree(tree);
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("unsupported signal fanout"),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_reports_and_keeps_a_label_on_the_retained_feedback_tap() {
    let sheet = checked_two_blocks();
    let source = copperpour_sexp::parse_sexp(include_str!(
        "../../../../../copperpour-core/tests/fixtures/schematic_wire_runs_kicad10.kicad_sch"
    ))
    .unwrap();
    let mut label = source.find("label").unwrap().clone();
    trial::translate_item(&mut label, (-139.7, -12.7)).unwrap();
    let id = label.find_str("uuid").unwrap().to_owned();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(label);
    let args = request(&sheet);
    let sheet = sheet.with_tree(tree);
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "improved", "{report}");
    let plan = &report["plan"];
    let route = plan["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|route| route["from_symbol"] == sheet.id("U2"))
        .unwrap();
    assert!(route["attachments"].as_array().unwrap().contains(&json!({
        "kind": "label", "uuid": id, "name": "LONG", "at_mm": [114.3, 88.9],
    })));
    let replayed = apply_for_test(&sheet, plan);
    let label = replayed.find("label").unwrap();
    assert_eq!(label.find_str("uuid"), Some(id.as_str()));
    assert_eq!(parse_at(label), Some((142.24, 91.44, 0.0)));
}

#[tokio::test]
async fn block_order_refuses_an_unresolved_custom_drawing_sheet() {
    let sheet = Sheet::fixture("two_blocks");
    let project = sheet.path.with_extension("kicad_pro");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
    settings["schematic"]["page_layout_descr_file"] = json!("missing.kicad_wks");
    std::fs::write(&project, settings.to_string()).unwrap();
    let report = served(&sheet, request(&sheet)).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("unresolved_worksheet_path"),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_reports_a_cycle_unless_the_return_link_is_declared() {
    use copperpour_sexp::schematic::format_wire;
    let sheet = checked_two_blocks();
    let mut args = request(&sheet);
    args["connectors"] = json!([]);

    // Replace the two outside leads with U2's output fed back to R1. Leave
    // both intra-stage feedback branches and the forward link in place.
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    let outer_routes = [
        [
            (63.5, 86.36),
            (68.58, 86.36),
            (68.58, 121.92),
            (147.32, 121.92),
            (147.32, 86.36),
            (152.4, 86.36),
        ],
        [
            (114.3, 88.9),
            (116.84, 88.9),
            (116.84, 129.54),
            (231.14, 129.54),
            (231.14, 88.9),
            (236.22, 88.9),
        ],
    ];
    let removed: BTreeSet<_> = extract_wires(&sheet.tree)
        .into_iter()
        .filter(|wire| {
            let ends = wire.ends();
            outer_routes
                .iter()
                .flat_map(|run| run.windows(2))
                .any(|leg| leg == ends || leg == [ends[1], ends[0]])
        })
        .map(|wire| wire.uuid.unwrap())
        .collect();
    assert_eq!(removed.len(), 10);
    items.retain(|item| {
        item.find_str("uuid")
            .is_none_or(|uuid| !removed.contains(uuid))
    });
    for [(x1, y1), (x2, y2)] in [
        [(114.3, 88.9), (119.38, 88.9)],
        [(119.38, 88.9), (119.38, 86.36)],
        [(119.38, 86.36), (152.4, 86.36)],
    ] {
        items.push(copperpour_sexp::parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
    }
    let sheet = sheet.with_tree(tree);
    let report = served(&sheet, args.clone()).await;
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("cycle without a declared feedback link"),
        "{report}"
    );
    let link = json!({"from": {"symbol": sheet.id("U2"), "pin": "1"}, "to": {"symbol": sheet.id("U1"), "pin": "3"}});
    args["feedback_links"] = json!([link]);
    let report = served(&sheet, args.clone()).await;
    assert!(
        report["ignored_edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| {
                edge["reason"] == "declared_feedback"
                    && edge["from"] == link["from"]
                    && edge["to"] == link["to"]
            }),
        "{report}"
    );
    assert_eq!(report["edges"].as_array().unwrap().len(), 1);
    assert!(
        report["blockers"].to_string().contains("U2 to U1 needs"),
        "{report}"
    );

    args["feedback_links"][0]["to"]["pin"] = json!("4");
    let report = served(&sheet, args).await;
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("does not match an observed directed link"),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_refuses_title_block_intrusion() {
    let report = shifted_chain((45.72, 83.82)).await;
    // U2 starts outside the title block. Its proposed move would enter it.
    assert_blocked(&report, "U2 would conflict with the title block");
}

#[tokio::test]
async fn block_order_refuses_to_pack_past_the_page_frame() {
    let report = shifted_chain((132.08, 0.0)).await;
    assert_blocked(&report, "J2 would conflict with the page frame");
}

async fn shifted_chain(offset: (f64, f64)) -> Value {
    let sheet = checked_two_blocks();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    for item in items
        .iter_mut()
        .filter(|item| matches!(item.head(), Some("wire" | "symbol" | "junction")))
    {
        trial::translate_item(item, offset).unwrap();
    }
    let args = request(&sheet);
    served(&sheet.with_tree(tree), args).await
}

fn assert_blocked(report: &Value, reason: &str) {
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null(), "{report}");
    assert_eq!(report["blockers"], json!([reason]), "{report}");
}

#[test]
fn block_order_pack_refuses_rectangles_that_overlap_in_the_same_column() {
    let sheet = checked_two_blocks();
    let ids = ["J1", "J2", "J3"].map(|reference| sheet.id(reference));
    let nodes: Vec<_> = ["J1", "J2", "J3"]
        .into_iter()
        .zip(&ids)
        .map(|(reference, id)| Node {
            id: SymbolId::deserialize(id).unwrap(),
            reference,
            connector: Some(None),
            series: Vec::new(),
            locked: false,
        })
        .collect();
    let owners: BTreeMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.uuid, index))
        .collect();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.retain(|node| {
        node.find_str("uuid")
            .is_none_or(|uuid| owners.contains_key(uuid))
    });
    let page = SheetBounds::new(&sheet.path, &tree).unwrap();
    let drawing = drawing::Drawing {
        owners: owners.clone(),
        boundaries: Vec::new(),
    };
    let selection = Selection { nodes, owners };

    // Both downstream rectangles can clear J3, but packing them against
    // the same left edge causes them to overlap each other.
    let result = placement::pack(&tree, &page, &selection, &drawing, &[1, 1, 0]);
    assert_eq!(result.err().as_deref(), Some("J1 would overlap J2"));
}

fn request(sheet: &Sheet) -> Value {
    let ids = |refs: &[&str]| refs.iter().map(|name| sheet.id(name)).collect::<Vec<_>>();
    json!({
        "schematic": sheet.path,
        "blocks": [
            {"anchor": sheet.id("U2"), "series_members": [sheet.id("R4")],
             "members": ids(&["R4", "R5", "R6", "C2", "#PWR06", "#PWR07", "#PWR08", "#PWR09", "#PWR010"])},
            {"anchor": sheet.id("U1"), "series_members": [sheet.id("R1")],
             "members": ids(&["R1", "R2", "R3", "C1", "#PWR01", "#PWR02", "#PWR03", "#PWR04", "#PWR05"])}
        ],
        "connectors": [
            {"symbol": sheet.id("J2"), "role": "output", "power_symbols": [sheet.id("#PWR012")]},
            {"symbol": sheet.id("J1"), "role": "input", "power_symbols": [sheet.id("#PWR011")]}
        ]
    })
}

async fn served(sheet: &Sheet, args: Value) -> Value {
    let (reply, body) = sheet.call_as("preview_block_order", args).await;
    assert_ne!(reply["isError"], true, "{reply}");
    assert_eq!(body["source"], "saved_file");
    assert_eq!(
        body["revision"],
        crate::hex::sha256_hex(&std::fs::read(&sheet.path).unwrap())
    );
    body
}

fn apply_for_test(sheet: &Sheet, plan: &Value) -> SexpNode {
    use copperpour_sexp::{
        parse_sexp,
        schematic::{format_junction, format_wire},
    };
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    for translation in plan["translations"].as_array().unwrap() {
        let offset = serde_json::from_value(translation["offset_mm"].clone()).unwrap();
        for uuid in translation["item_uuids"].as_array().unwrap() {
            let node = items
                .iter_mut()
                .find(|node| node.find_str("uuid") == uuid.as_str())
                .unwrap();
            trial::translate_item(node, offset).unwrap();
        }
    }
    for route in plan["routes"].as_array().unwrap() {
        let removed = route["replace_wire_uuids"].as_array().unwrap();
        items.retain(|node| {
            removed
                .iter()
                .all(|id| id.as_str() != node.find_str("uuid"))
        });
        let segments: Vec<[(f64, f64); 2]> =
            serde_json::from_value(route["segments_mm"].clone()).unwrap();
        for [(x1, y1), (x2, y2)] in segments {
            items.push(parse_sexp(&format_wire(x1, y1, x2, y2)).unwrap());
        }
        let new_junctions: Vec<(f64, f64)> =
            serde_json::from_value(route["new_junctions_mm"].clone()).unwrap();
        for (x, y) in new_junctions {
            items.push(parse_sexp(&format_junction(x, y)).unwrap());
        }
    }
    tree
}

#[tokio::test]
async fn block_order_improves_reversed_chain_without_writing() {
    let sheet = Sheet::fixture("two_blocks");
    let args = request(&sheet);
    let report = served(&sheet, args.clone()).await;
    assert_eq!(report["revision"], TWO_BLOCKS_SHA256);
    assert_eq!(report["status"], "improved", "{report}");
    assert_eq!(served(&sheet, args.clone()).await, report);
    let mut order = report["nodes"].as_array().unwrap().clone();
    order.sort_by_key(|node| node["column_index"].as_u64().unwrap());
    assert_eq!(
        order
            .iter()
            .map(|n| n["reference"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["J1", "U1", "U2", "J2"]
    );
    assert_eq!(report["comparison"]["verdict"], "improved");
    let ignored = report["ignored_edges"].as_array().unwrap();
    assert_eq!(ignored.len(), 2);
    assert!(
        ignored
            .iter()
            .all(|edge| edge["reason"] == "power_or_ground")
    );
    let input = report["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["reference"] == "J1")
        .unwrap();
    assert_eq!(input["before_mm"], input["after_mm"]);
    let translations = report["plan"]["translations"].as_array().unwrap();
    assert_eq!(translations.len(), 3);
    for (reference, offset) in [
        ("U1", [-78.74, 0.0]),
        ("U2", [27.94, 2.54]),
        ("J2", [-78.74, 2.54]),
    ] {
        let translation = translations
            .iter()
            .find(|item| item["symbol"] == sheet.id(reference))
            .unwrap();
        assert_eq!(translation["offset_mm"], json!(offset));
    }
    let routes = report["plan"]["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 3);
    let runs = |from: &str, to: &str| {
        routes
            .iter()
            .find(|r| r["from_symbol"] == sheet.id(from) && r["to_symbol"] == sheet.id(to))
            .unwrap()
    };
    for (from, to, length) in [("J1", "U1", 10.16), ("U1", "U2", 12.7), ("U2", "J2", 15.24)] {
        assert_eq!(runs(from, to)["drawn_length_mm"], length);
        assert_eq!(runs(from, to)["span_mm"], length);
    }
    assert_eq!(
        runs("U1", "U2")["attachments"][0]["at_mm"],
        json!([180.34, 88.9])
    );
    let replayed = apply_for_test(&sheet, &report["plan"]);
    let before = extract_wires(&sheet.tree);
    let after = extract_wires(&replayed);
    let length =
        |wires: &[copperpour_sexp::schematic::Wire]| wires.iter().map(|w| w.length()).sum::<f64>();
    assert_eq!((before.len(), round6(length(&before))), (43, 718.82));
    assert_eq!((after.len(), round6(length(&after))), (31, 215.9));
    for tree in [&sheet.tree, &replayed] {
        let wires = extract_wires(tree);
        let (overlaps, _, unresolved) =
            overlap_findings(tree, &wires, OVERLAP_TOLERANCE, Default::default());
        assert_eq!((overlaps, unresolved), (vec![], vec![]));
        let (contacts, _) = pin_contact_findings(tree, &wires, MIN_WIRE).unwrap();
        assert_eq!(contacts, Vec::<Value>::new());
        assert!(wires.iter().all(|w| w.length() >= MIN_WIRE - 1e-6));
    }
    let power = sheet.id("J3");
    let position = |tree: &SexpNode| {
        tree.find_all("symbol")
            .iter()
            .find(|n| n.find_str("uuid") == power["uuid"].as_str())
            .and_then(|n| parse_at(n))
    };
    assert_eq!(position(&replayed), position(&sheet.tree));
    sheet.export_named_fixture_pair(std::ffi::OsStr::new("two_blocks_order"), &replayed);
    let sheet = sheet.with_tree(replayed);
    let next = served(&sheet, args).await;
    assert_eq!(next["status"], "unchanged", "{next}");
    assert!(next["plan"].is_null());
}

#[tokio::test]
async fn block_order_does_not_offer_a_compact_trial_with_a_worse_score() {
    let sheet = checked_two_blocks();
    let args = request(&sheet);
    let report = served(&sheet, args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let mut tree = apply_for_test(&sheet, &report["plan"]);
    shift_output(&sheet, &mut tree, 157.48, 154.94);
    let report = served(&sheet.with_tree(tree), args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert_eq!(report["comparison"]["verdict"], "not_improved", "{report}");
    assert_eq!(
        report["blockers"],
        json!(["trial does not improve the shared layout score"])
    );
}

fn shift_output(sheet: &Sheet, tree: &mut SexpNode, pin_x: f64, new_pin_x: f64) {
    let connector = sheet.id("J2");
    let supply = sheet.id("#PWR012");
    let SexpNode::List(items) = tree else {
        unreachable!()
    };
    for item in items {
        let id = item.find_str("uuid");
        if id == connector["uuid"].as_str() || id == supply["uuid"].as_str() {
            trial::translate_item(item, (round6(new_pin_x - pin_x), 0.0)).unwrap();
        }
        if item.head() == Some("wire") {
            let SexpNode::List(children) = item else {
                unreachable!()
            };
            let points = children
                .iter_mut()
                .find(|child| child.head() == Some("pts"))
                .unwrap();
            let SexpNode::List(points) = points else {
                unreachable!()
            };
            for point in points
                .iter_mut()
                .skip(1)
                .filter(|p| p.get_f64(1) == Some(pin_x))
            {
                let SexpNode::List(xy) = point else {
                    unreachable!()
                };
                xy[1] = SexpNode::Atom(new_pin_x.to_string());
            }
        }
    }
}

#[tokio::test]
async fn block_order_carries_each_previewed_bypass_branch() {
    let mut sheet = Sheet::fixture("two_blocks");
    let original = sheet.tree.clone();
    let mut args = request(&sheet);
    let mut local_drawings = Vec::new();
    for [anchor, input, feedback, shunt, bypass] in [
        ["U1", "R1", "R2", "R3", "C1"],
        ["U2", "R4", "R5", "R6", "C2"],
    ] {
        let local = json!({
            "schematic": sheet.path,
            "anchor": sheet.id(anchor),
            "members": [sheet.id(input), sheet.id(feedback), sheet.id(shunt), sheet.id(bypass)],
            "assignments": [{"member": sheet.id(bypass), "anchor_pin": "5"}],
        });
        let report = sheet.serve(local.clone()).await;
        assert!(
            matches!(
                report["status"].as_str(),
                Some("improved" | "grouping_adds_wire")
            ),
            "{report}"
        );
        let plan = &report["plan"];
        for block in args["blocks"].as_array_mut().unwrap() {
            block["members"].as_array_mut().unwrap().retain(|member| {
                !plan["removed_power_symbol_uuids"]
                    .as_array()
                    .unwrap()
                    .contains(&member["uuid"])
            });
        }
        let next = sheet.replay(plan);
        let anchor = sheet.id(anchor);
        let bypass = sheet.id(bypass);
        local_drawings.push((anchor, bypass, local));
        sheet = sheet.with_tree(next);
    }
    let report = served(&sheet, args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");
    let replayed = apply_for_test(&sheet, &report["plan"]);
    let wiring = |tree: &SexpNode| {
        let wires = extract_wires(tree);
        let length = wires.iter().map(|w| w.length()).sum::<f64>();
        (wires.len(), round6(length))
    };
    assert_eq!(
        (wiring(&original), wiring(&replayed)),
        ((43, 718.82), (35, 246.38))
    );
    for (anchor, bypass, _) in &local_drawings {
        let id = |id| SymbolId::deserialize(id).unwrap();
        let before = Inventory::new(&sheet.tree).unwrap();
        let after = Inventory::new(&replayed).unwrap();
        let supply_before = before.symbol(id(anchor)).unwrap().pin("5").unwrap();
        let supply_after = after.symbol(id(anchor)).unwrap().pin("5").unwrap();
        let bypass_before = before.symbol(id(bypass)).unwrap().pin("1").unwrap();
        let bypass_after = after.symbol(id(bypass)).unwrap().pin("1").unwrap();
        assert_eq!(supply_before.drawn, bypass_before.drawn);
        assert_eq!(supply_after.drawn, bypass_after.drawn);
        let vector = |a: &super::super::inventory::Pin, b: &super::super::inventory::Pin| {
            [round6(b.tip.0 - a.tip.0), round6(b.tip.1 - a.tip.1)]
        };
        assert_eq!(
            vector(supply_after, bypass_after),
            vector(supply_before, bypass_before)
        );
    }
    sheet.export_named_fixture_pair(std::ffi::OsStr::new("two_blocks_prepared_order"), &replayed);
    let sheet = sheet.with_tree(replayed);
    let next = served(&sheet, args).await;
    assert_eq!(next["status"], "unchanged", "{next}");
    for (_, _, local) in local_drawings {
        let next = sheet.serve(local).await;
        assert!(
            matches!(next["status"].as_str(), Some("unchanged" | "not_improved")),
            "{next}"
        );
        assert!(next["plan"].is_null(), "{next}");
    }
}

#[tokio::test]
async fn block_order_refuses_a_fixed_note_in_the_trial() {
    let sheet = checked_two_blocks();
    let mut next = sheet.tree.clone();
    let note_sheet = copperpour_sexp::parse_sexp(include_str!(
        "../../../../../copperpour-core/tests/fixtures/schematic_note_bounds_kicad10.kicad_sch"
    ))
    .unwrap();
    let mut note = note_sheet.find("text").unwrap().clone();
    trial::translate_item(&mut note, (50.0, -57.0)).unwrap();
    let id = note.find_str("uuid").unwrap().to_owned();
    let SexpNode::List(items) = &mut next else {
        unreachable!()
    };
    items.push(note);
    let args = request(&sheet);
    let report = served(&sheet.with_tree(next), args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains(&format!("fixed text {id}")),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_refuses_a_route_through_a_foreign_label() {
    let sheet = checked_two_blocks();
    let args = request(&sheet);
    // A dangling label on the new U1-to-U2 lane, clear of both moved blocks,
    // would join its own net to the signal if the route were drawn.
    let label = copperpour_sexp::schematic::format_net_label("F", 107.95, 88.9, 0.0);
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(copperpour_sexp::parse_sexp(&label).unwrap());
    let report = served(&sheet.with_tree(tree), args).await;
    let attachments = json!([{"at_mm": [180.34, 88.9], "kind": "junction"}]);
    assert_blocked(
        &report,
        &format!(
            "U1 to U2: foreign_joins: label F at (107.95, 88.9) on net F; retained attachments: {attachments}"
        ),
    );
}

#[tokio::test]
async fn block_order_keeps_clear_of_labels_at_the_projects_ratios() {
    let sheet = checked_two_blocks();
    let args = request(&sheet);
    // At KiCad's default offset its text stays below the new U1-to-U2 lane. At
    // 2.0 the text is on the lane.
    let label = copperpour_sexp::schematic::format_net_label("F", 107.95, 92.71, 0.0);
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(copperpour_sexp::parse_sexp(&label).unwrap());
    let sheet = sheet.with_tree(tree);
    let report = served(&sheet, args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");

    let project = json!({"schematic": {"drawing": {"text_offset_ratio": 2.0}}});
    std::fs::write(sheet.path.with_extension("kicad_pro"), project.to_string()).unwrap();
    let report = served(&sheet, args).await;
    let attachments = json!([{"at_mm": [180.34, 88.9], "kind": "junction"}]);
    assert_blocked(
        &report,
        &format!(
            "U1 to U2: route would cross or overlap retained geometry, or its clearance could not be checked; retained attachments: {attachments}"
        ),
    );
}

/// The labels are clear of the blocks and of the new routes, so only the
/// comparison of the finished drawing sees their text.
#[tokio::test]
async fn block_order_compares_the_drawing_at_the_projects_ratios() {
    use copperpour_sexp::schematic::format_net_label;

    let sheet = checked_two_blocks();
    let args = request(&sheet);
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    // At 2.0 the level label's text moves up and the upright one's to the left.
    for label in [
        format_net_label("LEVEL", 25.4, 170.18, 0.0),
        format_net_label("UPRIGHT", 30.48, 167.64, 90.0),
    ] {
        items.push(copperpour_sexp::parse_sexp(&label).unwrap());
    }
    let sheet = sheet.with_tree(tree);
    let report = served(&sheet, args.clone()).await;
    assert_eq!(report["status"], "improved", "{report}");

    let project = json!({"schematic": {"drawing": {"text_offset_ratio": 2.0}}});
    std::fs::write(sheet.path.with_extension("kicad_pro"), project.to_string()).unwrap();
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    let blockers = report["blockers"].as_array().unwrap();
    assert_eq!(blockers.len(), 1, "{report}");
    let blocker = blockers[0].as_str().unwrap();
    for part in ["text_overlap", "LEVEL", "UPRIGHT"] {
        assert!(blocker.contains(part), "{blocker}");
    }
}

#[tokio::test]
async fn block_order_refuses_a_shape_in_the_boundary_route() {
    let sheet = checked_two_blocks();
    let args = request(&sheet);
    let shapes = copperpour_sexp::parse_sexp(include_str!(
        "../../../../../copperpour-core/tests/fixtures/schematic_shapes_kicad10.kicad_sch"
    ))
    .unwrap();
    let mut circle = shapes
        .find_all("circle")
        .into_iter()
        .find(|circle| circle.find_f64("radius") == Some(3.81))
        .unwrap()
        .clone();
    trial::translate_item(&mut circle, (36.83, -35.56)).unwrap();
    let id = circle.find_str("uuid").unwrap().to_owned();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(circle);
    let report = served(&sheet.with_tree(tree), args).await;
    let attachments = json!([{"at_mm": [114.3, 88.9], "kind": "junction"}]);
    assert_blocked(
        &report,
        &format!("U2 to J2: route crosses circle {id}; retained attachments: {attachments}"),
    );
}

#[tokio::test]
async fn block_order_ignores_an_overlap_on_a_node_that_stays_put() {
    let sheet = checked_two_blocks();
    let args = request(&sheet);
    let report = served(&sheet, args.clone()).await;
    let input = report["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["reference"] == "J1")
        .unwrap()["before_mm"]
        .clone();
    let shapes = copperpour_sexp::parse_sexp(include_str!(
        "../../../../../copperpour-core/tests/fixtures/schematic_shapes_kicad10.kicad_sch"
    ))
    .unwrap();
    let mut circle = shapes
        .find_all("circle")
        .into_iter()
        .find(|circle| circle.find_f64("radius") == Some(3.81))
        .unwrap()
        .clone();
    let center = circle.find("center").unwrap();
    let (x, y) = (center.get_f64(1).unwrap(), center.get_f64(2).unwrap());
    let target = (
        input["x_min"].as_f64().unwrap(),
        (input["y_min"].as_f64().unwrap() + input["y_max"].as_f64().unwrap()) / 2.0,
    );
    trial::translate_item(&mut circle, (target.0 - x, target.1 - y)).unwrap();
    let mut tree = sheet.tree.clone();
    let SexpNode::List(items) = &mut tree else {
        unreachable!()
    };
    items.push(circle);
    let report = served(&sheet.with_tree(tree), args).await;
    assert_eq!(report["status"], "improved", "{report}");
}

#[tokio::test]
async fn block_order_refuses_locked_output_and_reversed_locked_stages() {
    let sheet = Sheet::fixture("two_blocks");
    let mut args = request(&sheet);
    args["connectors"][0]["locked"] = json!(true);
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert_eq!(
        report["blockers"],
        json!(["U2 to J2 needs 96.52 mm (limit 17.78 mm); locked J2"]),
        "{report}"
    );

    let mut args = request(&sheet);
    args["blocks"][0]["locked"] = json!(true);
    args["blocks"][1]["locked"] = json!(true);
    let report = served(&sheet, args).await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"].to_string().contains("order conflict"),
        "{report}"
    );
}

#[tokio::test]
async fn block_order_refuses_shared_open_drain_drivers() {
    let sheet = Sheet::fixture("shared_rail");
    let report = served(
        &sheet,
        json!({
            "schematic": sheet.path,
            "blocks": [
                {"anchor": sheet.id("U1"), "members": []},
                {"anchor": sheet.id("U2"), "members": []},
            ],
        }),
    )
    .await;
    assert_eq!(report["status"], "blocked", "{report}");
    assert!(report["plan"].is_null());
    assert!(
        report["blockers"]
            .to_string()
            .contains("several possible drivers"),
        "{report}"
    );
}
