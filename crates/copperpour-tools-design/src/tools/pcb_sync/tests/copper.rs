use super::*;

/// The via and the zone on GND, which leaves the schematic, follow the
/// pads off it; copper on VCC, still in the schematic, and on no net
/// stays without a note.
#[test]
fn the_vias_and_zones_of_a_net_that_left_follow_its_pads() {
    let (mut plan, board, net_names) = plan_moving_gnd("NEW", "NEW");
    let copper = [
        copper(CopperKind::Via, "via-gnd", "GND"),
        copper(CopperKind::Via, "via-vcc", "VCC"),
        copper(CopperKind::Via, "via-none", ""),
        copper(CopperKind::Zone, "zone-gnd", "GND"),
    ];

    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &BTreeMap::new(),
        None,
    );

    assert_eq!(
        plan.copper_net_changes,
        vec![
            moved(CopperKind::Via, "via-gnd", "GND", "NEW"),
            moved(CopperKind::Zone, "zone-gnd", "GND", "NEW"),
        ]
    );
    assert_eq!(plan.counts.copper_net_changes.planned, 2);
    assert_eq!(note_codes(&plan), []);
}

/// GND splits: R1's pad goes to A, R2's to B. As in KiCad, the last pad
/// sets the net map, so the via and the zone with no connected pad go to
/// B; the zone R1's pad touches goes to A.
#[test]
fn a_zone_takes_the_net_of_a_pad_connected_to_it_first() {
    let (mut plan, board, net_names) = plan_moving_gnd("A", "B");
    let copper = [
        copper(CopperKind::Via, "via", "GND"),
        copper(CopperKind::Zone, "zone-r1", "GND"),
        copper(CopperKind::Zone, "zone-alone", "GND"),
    ];
    let zone_pads = BTreeMap::from([(
        "zone-r1".to_string(),
        vec![("R1-kiid".to_string(), "2".to_string())],
    )]);

    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &zone_pads,
        None,
    );

    assert_eq!(
        plan.copper_net_changes,
        vec![
            moved(CopperKind::Via, "via", "GND", "B"),
            moved(CopperKind::Zone, "zone-r1", "GND", "A"),
            moved(CopperKind::Zone, "zone-alone", "GND", "B"),
        ]
    );
}

/// A pad connected to the zone that stays on the zone's own net is passed
/// over, as KiCad's `if( getNetname( pad ) != zone->GetNetname() )` passes
/// it (`board_netlist_updater.cpp:1786`, 10.0.8): H1, a footprint the
/// schematic does not touch (a mounting hole or fiducial), keeps its pad 2
/// on GND under the GND zone. Listed before R1's pad, the zone still takes
/// R1's new net; listed alone, the net map gives the net (#866 review).
#[test]
fn a_connected_pad_that_stays_on_the_zones_net_is_passed_over() {
    let (mut plan, mut board, net_names) = plan_moving_gnd("A", "B");
    board.footprints.push(board_resistor("H1", None));
    let copper = [
        copper(CopperKind::Zone, "zone-h1-first", "GND"),
        copper(CopperKind::Zone, "zone-h1-only", "GND"),
    ];
    let h1 = ("H1-kiid".to_string(), "2".to_string());
    let r1 = ("R1-kiid".to_string(), "2".to_string());
    let zone_pads = BTreeMap::from([
        ("zone-h1-first".to_string(), vec![h1.clone(), r1]),
        ("zone-h1-only".to_string(), vec![h1]),
    ]);

    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &zone_pads,
        None,
    );

    assert_eq!(
        plan.copper_net_changes,
        vec![
            moved(CopperKind::Zone, "zone-h1-first", "GND", "A"),
            moved(CopperKind::Zone, "zone-h1-only", "GND", "B"),
        ]
    );
}

/// KiCad records a pad's move in the net map only when its new net is
/// not empty: R2's pad 2 losing its net does not take the via off to no
/// net, and R1's pad 2 moving to A still leads it there.
#[test]
fn a_pad_that_loses_its_net_leaves_the_net_map_alone() {
    let (mut plan, board, net_names) = plan_moving_gnd("A", "");
    let copper = [copper(CopperKind::Via, "via", "GND")];

    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &BTreeMap::new(),
        None,
    );

    assert_eq!(
        plan.copper_net_changes,
        vec![moved(CopperKind::Via, "via", "GND", "A")]
    );
}

/// Copper on a net that left the schematic, with no pad moving off it,
/// stays while a pad keeps the net, each item with KiCad's warning as a
/// note naming it: H1, which no symbol matches, keeps OLD on its pad 2.
#[test]
fn copper_on_a_net_no_pad_moves_off_stays_with_a_note() {
    let (mut plan, mut board, net_names) = plan_moving_gnd("NEW", "NEW");
    board.footprints.push(footprint_keeping("H1", "OLD"));
    let copper = [
        copper(CopperKind::Via, "via-old", "OLD"),
        copper(CopperKind::Zone, "zone-old", "OLD"),
    ];

    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &BTreeMap::new(),
        None,
    );

    assert_eq!(plan.copper_net_changes, []);
    assert_eq!(
        note_codes(&plan),
        [
            ("via_net_not_in_schematic", Some("via-old")),
            ("zone_net_not_in_schematic", Some("zone-old")),
        ]
    );
    assert_eq!(plan.status, PlanStatus::Ready);
}

/// KiCad does not move a zone whose net starts with a schematic net's name
/// (`isInNetlist`), and gives it no note; a via gets no such reading. H1
/// keeps NEW_1, so the zone and via on it stay. KiCad still removes NEW_2,
/// which no pad holds, and leaves the zone on it on no net (#1249).
#[test]
fn a_zone_on_a_pseudo_name_of_a_schematic_net_stays() {
    let (mut plan, mut board, net_names) = plan_moving_gnd("NEW", "NEW");
    board.footprints.push(footprint_keeping("H1", "NEW_1"));
    let copper = [
        copper(CopperKind::Zone, "zone", "NEW_1"),
        copper(CopperKind::Via, "via", "NEW_1"),
        copper(CopperKind::Zone, "zone-unheld", "NEW_2"),
    ];

    // Not even by a pad connected to it whose net changes.
    let zone_pads = BTreeMap::from([(
        "zone".to_string(),
        vec![("R1-kiid".to_string(), "2".to_string())],
    )]);

    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &zone_pads,
        None,
    );

    assert_eq!(
        plan.copper_net_changes,
        vec![moved(CopperKind::Zone, "zone-unheld", "NEW_2", "")]
    );
    assert_eq!(
        note_codes(&plan),
        [("via_net_not_in_schematic", Some("via"))]
    );
}

/// A footprint no symbol matches, as the plan keeps it, with `net` on its
/// pad 2.
fn footprint_keeping(reference: &str, net: &str) -> BoardFootprint {
    let mut footprint = board_resistor(reference, None);
    footprint.pad_nets.insert("2".to_string(), net.to_string());
    footprint
}

/// #1249: R1 and R2 move off GND, which leaves the schematic, and the plan
/// deletes H2, the only pad on GONE, so KiCad's Update PCB removes both
/// nets and ORPHAN, which no pad holds, and leaves the copper still on them
/// on no net: the via and zone the net map does not move, and every track
/// and arc but the one KiCad's connectivity carries with a pad. A track on
/// VCC, on no net, or on OLD, which H1 keeps, stays without a note.
#[test]
fn copper_on_a_net_kicad_removes_goes_to_no_net() {
    let (mut plan, mut board, net_names) = plan_moving_gnd("NEW", "NEW");
    board.footprints.push(footprint_keeping("H1", "OLD"));
    board.footprints.push(footprint_keeping("H2", "GONE"));
    plan.changes.push(PlannedChange::Delete {
        kiid: "H2-kiid".to_string(),
        reference: "H2".to_string(),
        footprint_id: "Resistor_SMD:R_0603_1608Metric".to_string(),
        reason: WithoutSymbolReason::SymbolRemoved,
    });
    let tracks = [
        copper(CopperKind::Track, "track-gnd", "GND"),
        copper(CopperKind::Arc, "arc-gnd", "GND"),
        copper(CopperKind::Track, "track-carried", "GND"),
        copper(CopperKind::Track, "track-gone", "GONE"),
        copper(CopperKind::Track, "track-vcc", "VCC"),
        copper(CopperKind::Track, "track-none", ""),
        copper(CopperKind::Track, "track-old", "OLD"),
    ];
    let copper = [
        copper(CopperKind::Via, "via-orphan", "ORPHAN"),
        copper(CopperKind::Zone, "zone-orphan", "ORPHAN"),
    ];
    let carried = BTreeSet::from(["track-carried".to_string()]);

    let unchecked = plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &tracks,
        &net_names,
        &BTreeMap::new(),
        Some(&carried),
    );

    assert_eq!(
        plan.copper_net_changes,
        vec![
            moved(CopperKind::Via, "via-orphan", "ORPHAN", ""),
            moved(CopperKind::Zone, "zone-orphan", "ORPHAN", ""),
            moved(CopperKind::Track, "track-gnd", "GND", ""),
            moved(CopperKind::Arc, "arc-gnd", "GND", ""),
            moved(CopperKind::Track, "track-gone", "GONE", ""),
        ]
    );
    assert_eq!(plan.counts.copper_net_changes.planned, 5);
    assert_eq!(note_codes(&plan), []);
    assert!(!unchecked);
}

/// #1249: R1's and R2's pads take no new net, so GND, which no pad keeps,
/// is removed. A stitching via KiCad lists as joined to R1's pad through
/// the GND pour is no copper KiCad's connectivity carries: with the list or
/// without it, it goes to no net, as the dry run that does not read the
/// list plans it.
#[test]
fn a_via_kicad_lists_as_connected_still_goes_with_a_removed_net() {
    let copper = [copper(CopperKind::Via, "via-stitch", "GND")];
    let listed = BTreeSet::from(["via-stitch".to_string()]);
    for carried in [None, Some(&listed)] {
        let (mut plan, board, net_names) = plan_moving_gnd("", "");

        plan_copper_nets(
            &mut plan,
            &board,
            &copper,
            &[],
            &net_names,
            &BTreeMap::new(),
            carried,
        );

        assert_eq!(
            plan.copper_net_changes,
            vec![moved(CopperKind::Via, "via-stitch", "GND", "")]
        );
    }
}

/// #1249: without KiCad's list of the copper connected to the reassigned
/// pads, a track on GND, which they leave for NEW, may move with them, so
/// it stays and the plan says it left one unchecked; one on ORPHAN, which no
/// pad leaves, goes to no net. With H1 keeping GND, KiCad keeps the net, and
/// nothing is left unchecked.
#[test]
fn without_the_connected_copper_a_track_on_a_net_a_pad_leaves_stays() {
    let tracks = [
        copper(CopperKind::Track, "track-gnd", "GND"),
        copper(CopperKind::Track, "track-orphan", "ORPHAN"),
    ];
    for (h1_keeps_gnd, expected) in [(false, true), (true, false)] {
        let (mut plan, mut board, net_names) = plan_moving_gnd("NEW", "NEW");
        if h1_keeps_gnd {
            board.footprints.push(footprint_keeping("H1", "GND"));
        }

        let unchecked = plan_copper_nets(
            &mut plan,
            &board,
            &[],
            &tracks,
            &net_names,
            &BTreeMap::new(),
            None,
        );

        assert_eq!(
            plan.copper_net_changes,
            vec![moved(CopperKind::Track, "track-orphan", "ORPHAN", "")]
        );
        assert_eq!(unchecked, expected);
    }
}

/// The net map comes from the pad changes still planned: with the
/// updates taken off, as the preflight takes off a skipped part's, no
/// copper moves.
#[test]
fn copper_follows_only_the_pad_changes_still_planned() {
    let (mut plan, board, net_names) = plan_moving_gnd("NEW", "NEW");
    plan.changes.clear();
    let copper = [copper(CopperKind::Via, "via", "GND")];

    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &BTreeMap::new(),
        None,
    );

    assert_eq!(plan.copper_net_changes, []);
    assert_eq!(
        note_codes(&plan),
        [("via_net_not_in_schematic", Some("via"))]
    );
}

/// A plan with a conflict moves no copper and notes none; a plan refused
/// later drops the moves it planned.
#[test]
fn a_refused_plan_moves_no_copper() {
    let copper = [copper(CopperKind::Via, "via", "GND")];
    let (mut conflicted, board, net_names) = plan_moving_gnd("NEW", "NEW");
    conflicted.status = PlanStatus::Conflict;
    plan_copper_nets(
        &mut conflicted,
        &board,
        &copper,
        &[],
        &net_names,
        &BTreeMap::new(),
        None,
    );
    assert_eq!(conflicted.copper_net_changes, []);
    assert_eq!(note_codes(&conflicted), []);

    let (mut plan, board, net_names) = plan_moving_gnd("NEW", "NEW");
    plan_copper_nets(
        &mut plan,
        &board,
        &copper,
        &[],
        &net_names,
        &BTreeMap::new(),
        None,
    );
    assert_eq!(plan.counts.copper_net_changes.planned, 1);
    refuse_plan(
        &mut plan,
        vec![conflict("preflight_conflict", "refused".to_string(), None)],
    );
    assert_eq!(plan.copper_net_changes, []);
    assert_eq!(plan.counts.copper_net_changes.planned, 0);
}

/// #779: a copper zone counts as copper on its own net only. KiCad's
/// captured messages carry the pour's net and the rule area's lack of one.
#[test]
fn a_zone_pours_only_its_own_net() {
    let ZoneNet::Copper(net) = zone_net(GND_POUR) else {
        panic!("the captured pour is a copper zone");
    };
    assert_eq!(net.name, "GND");
    assert_eq!(zone_net(RULE_AREA), ZoneNet::RuleArea);
    assert_eq!(zone_net(&pour_without_a_net().value), ZoneNet::Unreadable);
    assert_eq!(zone_net(&[0xff, 0xff]), ZoneNet::Unreadable);
}

/// #779 through `tools/call`: a `GND` pour and a rule area on the board
/// leave a pad on `VCC`, which has no copper, free to change net.
#[tokio::test]
async fn a_pour_does_not_block_a_net_it_does_not_carry() {
    let plan = plan_moving_off("VCC", vec![zone_item(GND_POUR), zone_item(RULE_AREA)]).await;

    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(routed_pad_conflicts(&plan), Vec::<String>::new());
    let update = &plan["changes"][0];
    assert_eq!(update["kind"], "update", "{plan:#}");
    assert_eq!(update["reference"], "R1", "{plan:#}");
}

/// The pour's own net still conflicts: moving `R1`'s `GND` pad would
/// leave it under copper KiCad pours as `GND`.
#[tokio::test]
async fn a_pour_still_blocks_its_own_net() {
    let plan = plan_moving_off("GND", vec![zone_item(GND_POUR)]).await;

    assert_eq!(plan["status"], "conflict", "{plan:#}");
    assert_eq!(
        routed_pad_conflicts(&plan),
        vec!["R1 pad 2 would change from 'GND' to 'NEW_NET' while routed copper uses that net"],
    );
}

/// Moving a pad onto the pour's net conflicts too: the check covers the
/// new net as well as the old one.
#[tokio::test]
async fn a_pour_blocks_a_pad_moving_onto_its_net() {
    let served = ServedSync::holding(HeldBoard {
        footprints: vec![schematic_backed_resistor()],
        zones: vec![zone_item(GND_POUR)],
        nets: vec!["VCC", "GND"],
    })
    .await;
    let netlist = ONE_RESISTOR
        .replace("Resistor_SMD:R_0603_1608Metric", "Resistor_SMD:R_0402")
        .replace("(name \"/Power/VCC\")", "(name \"GND\")");

    let plan = served.dry_run(&netlist).await;

    assert_eq!(plan["status"], "conflict", "{plan:#}");
    assert_eq!(
        routed_pad_conflicts(&plan),
        vec!["R1 pad 1 would change from 'VCC' to 'GND' while routed copper uses that net"],
    );
}

/// The plan #779 unblocks applies: KiCad's board ends with `R1` pad 1 on
/// `NEW_NET` under the `GND` pour it was refused for before.
#[tokio::test]
async fn a_pad_under_a_pour_on_another_net_is_reassigned() {
    let served = ServedSync::holding(HeldBoard {
        footprints: vec![schematic_backed_resistor()],
        zones: vec![zone_item(GND_POUR), zone_item(RULE_AREA)],
        nets: vec!["VCC", "GND"],
    })
    .await;

    let applied = served.apply(&netlist_moving_off("VCC")).await;

    assert_eq!(applied["status"], "applied", "{applied:#}");
    let held = served.held.lock().unwrap();
    let footprint = copperpour_ipc::proto::kiapi::board::types::FootprintInstance::decode(
        held[0].value.as_slice(),
    )
    .expect("the board's R1");
    let r1 = board_footprint_from_instance(&footprint).expect("R1 identity");
    assert_eq!(r1.pad_nets.get("1").map(String::as_str), Some("NEW_NET"));
    assert_eq!(r1.pad_nets.get("2").map(String::as_str), Some("GND"));
}

/// A copper zone whose net cannot be read could pour any net, so the
/// board still fails closed for every one of them.
#[tokio::test]
async fn a_pour_without_a_net_blocks_every_net() {
    let plan = plan_moving_off("VCC", vec![pour_without_a_net()]).await;

    assert_eq!(plan["status"], "conflict", "{plan:#}");
    assert_eq!(
        routed_pad_conflicts(&plan),
        vec!["R1 pad 1 would change from 'VCC' to 'NEW_NET' while routed copper uses that net"],
        "{plan:#}"
    );
}

/// #38 through `tools/call`: the conflict names the change; a dry run
/// that acknowledges it plans the update; the apply of that plan moves
/// R1's pad 2 off the pour's net and reports the copper on both nets and
/// DRC of the board KiCad then holds. The mock lists the pour on the new
/// net once the commit ends, so only a readback after it reports that.
#[tokio::test]
async fn an_acknowledged_routed_pad_net_change_is_applied_and_checked() {
    let served = served_r1_under_the_gnd_pour().await;
    served.list_zones_after_commit(vec![pour_on("NEW_NET")]);
    let netlist = netlist_moving_off("GND");

    let refused = served.dry_run(&netlist).await;
    assert_eq!(refused["status"], "conflict", "{refused:#}");
    let diagnostic = &refused["diagnostics"][0];
    assert_eq!(diagnostic["code"], "routed_pad_net_change", "{refused:#}");
    assert_eq!(diagnostic["reference"], "R1", "{refused:#}");
    assert_eq!(
        diagnostic["net_change"],
        serde_json::json!({ "pad": "2", "from": "GND", "to": "NEW_NET" }),
        "{refused:#}"
    );
    let acknowledged = acknowledging_each(&refused);

    let (_, plan) = served
        .sync(
            &netlist,
            serde_json::json!({ "acknowledged_net_changes": acknowledged }),
        )
        .await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["changes"][0]["kind"], "update", "{plan:#}");
    assert_eq!(plan["changes"][0]["pad_nets"]["2"], "NEW_NET", "{plan:#}");
    let noted = &plan["diagnostics"][0];
    assert_eq!(noted["code"], "routed_pad_net_change_acknowledged");
    assert_eq!(noted["net_change"], diagnostic["net_change"]);
    // #1224: what KiCad 10.0.8 does with the copper connected to the pad.
    assert!(
        noted["message"]
            .as_str()
            .unwrap()
            .contains("only when it reaches no pad keeping another net"),
        "{plan:#}"
    );
    assert!(plan.get("routed_copper").is_none(), "{plan:#}");
    assert!(plan.get("drc").is_none(), "{plan:#}");

    let (is_error, applied) = served
        .sync(
            &netlist,
            serde_json::json!({
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"],
                "acknowledged_net_changes": acknowledged,
            }),
        )
        .await;

    assert!(!is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(applied["outcome"]["status"], "complete");
    assert_eq!(held_r1_pad_2(&served).as_deref(), Some("NEW_NET"));
    assert_eq!(
        applied["routed_copper"],
        serde_json::json!([
            { "net": "GND", "before_count": 1, "after_count": 0 },
            { "net": "NEW_NET", "before_count": 0, "after_count": 1 },
        ]),
        "{applied:#}"
    );
    assert_eq!(
        applied["drc"],
        serde_json::json!({
            "clean": false,
            "violations": 1,
            "unconnected_items": 0,
            "schematic_parity_violations": 0,
            "project_rules_applied": true,
            "creepage_skipped": false,
        }),
        "{applied:#}"
    );
}

/// A track on `net` with KIID `kiid`, as KiCad lists it (#1224).
fn track_on(kiid: &str, net: &str) -> prost_types::Any {
    let mut track = copperpour_ipc::builders::build_track(net, 1, "F.Cu", 0.25, 1.0, 1.0, 2.0, 1.0);
    track.id = Some(copperpour_ipc::proto::kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track")
}

/// R1's capture again as R2, as the board KiCad wrote holds it
/// (`specctra_two_resistors`), bound to its own symbol on the `/Power/` sheet.
fn r2_on_the_power_sheet() -> prost_types::Any {
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    use copperpour_ipc::proto::kiapi::common::types::Kiid;
    let mut r2 = FootprintInstance::decode(schematic_backed_resistor().value.as_slice()).unwrap();
    r2.id = Some(Kiid {
        value: "22222222-2222-4222-8222-222222222222".to_string(),
    });
    r2.symbol_path.as_mut().unwrap().path[1].value = "r2-symbol-uuid".to_string();
    set_field_text(&mut r2.reference_field, "Reference", "R2");
    for child in &mut r2.definition.as_mut().unwrap().items {
        if copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
            let mut pad = Pad::decode(child.value.as_slice()).unwrap();
            pad.id = Some(Kiid {
                value: format!("R2-pad-{}", pad.number),
            });
            *child = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
        }
    }
    copperpour_ipc::builders::pack_any(&r2, "kiapi.board.types.FootprintInstance")
}

/// The acknowledged apply of `netlist` on `served`, and the `(code,
/// reference, net_change, kiid)` of each copper item it names as left on an
/// old net.
async fn copper_named_after(
    served: &ServedSync,
    netlist: &str,
) -> (serde_json::Value, Vec<[serde_json::Value; 4]>) {
    let (plan, acknowledged) = acknowledged_dry_run(served, netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    let (is_error, applied) = apply_acknowledged(served, netlist, &plan, &acknowledged).await;
    assert!(!is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    let named = applied["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|note| {
            note["code"] == "connected_copper_on_old_net"
                || note["code"] == "connected_copper_through_zone"
                || note["code"] == "track_net_not_in_schematic"
        })
        .map(|note| {
            [
                note["code"].clone(),
                note["reference"].clone(),
                note["net_change"].clone(),
                note["kiid"].clone(),
            ]
        })
        .collect();
    (applied, named)
}

/// The KIID of a pad as the board lists it.
fn pad_kiid(pad: prost_types::Any) -> String {
    copperpour_ipc::proto::kiapi::board::types::Pad::decode(pad.value.as_slice())
        .unwrap()
        .id
        .unwrap()
        .value
}

/// R1's pad 2 moves from GND to NEW_NET, and R2, on the `/Power/` sheet,
/// keeps GND on its pad 2.
fn netlist_r1_leaving_gnd_r2_keeps() -> String {
    let r2 = r#"    (comp (ref "R2") (value "1k") (footprint "Resistor_SMD:R_0402")
      (sheetpath (names "/Power/") (tstamps "/sheet-uuid/"))
      (tstamps "r2-symbol-uuid"))
"#;
    r1_netlist_with(
        "1k",
        "Resistor_SMD:R_0402",
        r2,
        r#"    (net (code "3") (name "NEW_NET") (class "Default")
      (node (ref "R1") (pin "2") (pintype "passive")))
"#,
    )
    .replace(
        r#"(node (ref "R1") (pin "1") (pintype "passive"))"#,
        r#"(node (ref "R1") (pin "1") (pintype "passive")) (node (ref "R2") (pin "1") (pintype "passive"))"#,
    )
    .replace(
        r#"(node (ref "R1") (pin "2") (pintype "passive")))
    (net (code "3")"#,
        r#"(node (ref "R2") (pin "2") (pintype "passive")))
    (net (code "3")"#,
    )
}

/// #1224: R1's pad 2 moves off GND, which R2's pad 2 keeps. A track and a
/// via join the two pads, so KiCad lists them as connected to R1's pad
/// before the commit, and its commit leaves them on GND, as its Update PCB
/// does (KiCad 10.0.8). The apply names each with R1's change and stays
/// complete.
#[tokio::test]
async fn connected_copper_kicad_leaves_on_the_old_net_is_named() {
    let served = ServedSync::holding(HeldBoard {
        footprints: vec![schematic_backed_resistor(), r2_on_the_power_sheet()],
        zones: vec![zone_item(GND_POUR)],
        nets: vec!["VCC", "GND"],
    })
    .await;
    served.hold_drc_report(r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#);
    let track = track_on("track-joined", "GND");
    let via = via_on("via-joined", "GND");
    served.tracks.lock().unwrap().push(track.clone());
    served.vias.lock().unwrap().push(via.clone());
    let r1_pad_2 = pad_kiid(r1_pad("2"));
    served
        .connected
        .lock()
        .unwrap()
        .insert(r1_pad_2, vec![track, via]);
    let (applied, named) = copper_named_after(&served, &netlist_r1_leaving_gnd_r2_keeps()).await;

    let named_with_r1 = |kiid: &str| {
        [
            json!("connected_copper_on_old_net"),
            json!("R1"),
            json!({ "pad": "2", "from": "GND", "to": "NEW_NET" }),
            json!(kiid),
        ]
    };
    assert_eq!(
        named,
        vec![named_with_r1("track-joined"), named_with_r1("via-joined")],
        "{applied:#}"
    );
    // The copper still reaches R2's pad on GND: moving it would break that.
    for note in applied["diagnostics"].as_array().unwrap() {
        if note["code"] == "connected_copper_on_old_net" {
            let message = note["message"].as_str().unwrap();
            assert!(message.ends_with("stays on 'GND'; reroute it"), "{message}");
        }
    }
    assert_eq!(applied["outcome"]["status"], "complete");
}

/// #1224: R1's pad 2 moves off GND, and the track KiCad lists as connected
/// to it reaches no pad keeping GND (case a), so KiCad's commit moves the
/// track to the pad's new net. The apply names nothing.
#[tokio::test]
async fn connected_copper_kicad_moves_with_the_pad_is_not_named() {
    let served = served_r1_under_the_gnd_pour().await;
    served
        .tracks
        .lock()
        .unwrap()
        .push(track_on("track-moved", "GND"));
    *served.tracks_after_commit.lock().unwrap() = Some(vec![track_on("track-moved", "NEW_NET")]);
    served
        .connected
        .lock()
        .unwrap()
        .insert(pad_kiid(r1_pad("2")), vec![track_on("track-moved", "GND")]);

    let (applied, named) = copper_named_after(&served, &netlist_moving_off("GND")).await;

    assert_eq!(named, Vec::<[serde_json::Value; 4]>::new(), "{applied:#}");
    // KiCad's commit moves it, not the plan (#1249).
    assert_eq!(track_moves(&applied), [], "{applied:#}");
    // The check ran: nothing was named because the track moved.
    assert!(
        !applied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["code"] == "connected_copper_unchecked"),
        "{applied:#}"
    );
}

/// R1's pad 2 moves from GND to NEW_NET and R2's, on the `/Power/` sheet,
/// to OTHER_NET, so GND leaves the schematic.
fn netlist_r1_and_r2_leaving_gnd() -> String {
    let r2 = r#"    (comp (ref "R2") (value "1k") (footprint "Resistor_SMD:R_0402")
      (sheetpath (names "/Power/") (tstamps "/sheet-uuid/"))
      (tstamps "r2-symbol-uuid"))
"#;
    r1_netlist_with(
        "1k",
        "Resistor_SMD:R_0402",
        r2,
        r#"    (net (code "3") (name "NEW_NET") (class "Default")
      (node (ref "R1") (pin "2") (pintype "passive")))
    (net (code "4") (name "OTHER_NET") (class "Default")
      (node (ref "R2") (pin "2") (pintype "passive")))
"#,
    )
    .replace(
        r#"(node (ref "R1") (pin "1") (pintype "passive"))"#,
        r#"(node (ref "R1") (pin "1") (pintype "passive")) (node (ref "R2") (pin "1") (pintype "passive"))"#,
    )
    .replace(
        r#"    (net (code "2") (name "GND") (class "Default")
      (node (ref "R1") (pin "2") (pintype "passive")))
"#,
        "",
    )
}

/// Each track and arc the mock's board holds, with its net.
fn held_track_nets(served: &ServedSync) -> Vec<(String, String)> {
    use copperpour_ipc::proto::kiapi::board::types::{Arc, Track};
    served
        .tracks
        .lock()
        .unwrap()
        .iter()
        .map(|item| {
            let bytes = item.value.as_slice();
            let (id, net) = if item.type_url.ends_with(".Arc") {
                let arc = Arc::decode(bytes).unwrap();
                (arc.id, arc.net)
            } else {
                let track = Track::decode(bytes).unwrap();
                (track.id, track.net)
            };
            (
                id.unwrap().value,
                net.map(|net| net.name).unwrap_or_default(),
            )
        })
        .collect()
}

/// The tracks and arcs a served sync response moves.
fn track_moves(response: &serde_json::Value) -> Vec<(String, String, String, String)> {
    copper_moves(response)
        .into_iter()
        .filter(|(kind, ..)| kind == "track" || kind == "arc")
        .collect()
}

/// #1249: R1's pad 2 moves from GND to NEW_NET and R2's to OTHER_NET, so no
/// pad keeps GND, which leaves the schematic, and KiCad's Update PCB removes
/// it. One track joins the two pads, so KiCad lists it as connected to each,
/// and its connectivity leaves it, the pads taking two nets
/// (`propagateConnections`), as it leaves a track joined to neither. Both end
/// on no net: the dry run lists them, the apply moves them and reads them
/// back, and names neither.
#[tokio::test]
async fn copper_kicad_leaves_on_a_net_it_removes_goes_to_no_net() {
    let served = ServedSync::holding(HeldBoard {
        footprints: vec![schematic_backed_resistor(), r2_on_the_power_sheet()],
        zones: vec![zone_item(GND_POUR)],
        nets: vec!["VCC", "GND"],
    })
    .await;
    served.hold_drc_report(r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#);
    let shared = track_on("track-shared", "GND");
    *served.tracks.lock().unwrap() = vec![shared.clone(), track_on("track-loose", "GND")];
    // `r2_on_the_power_sheet` names R2's pads `R2-pad-N`.
    for pad in [pad_kiid(r1_pad("2")), "R2-pad-2".to_string()] {
        served
            .connected
            .lock()
            .unwrap()
            .insert(pad, vec![shared.clone()]);
    }
    let netlist = netlist_r1_and_r2_leaving_gnd();
    let (plan, _) = acknowledged_dry_run(&served, &netlist).await;
    let to_no_net = vec![
        move_of("track", "track-shared", "GND", ""),
        move_of("track", "track-loose", "GND", ""),
    ];
    assert_eq!(track_moves(&plan), to_no_net, "{plan:#}");

    let (applied, named) = copper_named_after(&served, &netlist).await;

    assert_eq!(track_moves(&applied), to_no_net, "{applied:#}");
    assert_eq!(
        held_track_nets(&served),
        [("track-shared", ""), ("track-loose", "")]
            .map(|(kiid, net)| (kiid.to_string(), net.to_string()))
    );
    assert_eq!(named, Vec::<[serde_json::Value; 4]>::new(), "{applied:#}");
}

/// A GND track, or arc when `mid` is given, on `layer` from `start` to
/// `end`, as KiCad lists it.
fn gnd_copper(
    kiid: &str,
    layer: &str,
    start: Option<copperpour_ipc::proto::kiapi::common::types::Vector2>,
    mid: Option<copperpour_ipc::proto::kiapi::common::types::Vector2>,
    end: Option<copperpour_ipc::proto::kiapi::common::types::Vector2>,
) -> prost_types::Any {
    use copperpour_ipc::builders::{build_track, build_track_arc, pack_any};
    let id = Some(copperpour_ipc::proto::kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    if mid.is_some() {
        let mut arc = build_track_arc("GND", 1, layer, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        (arc.id, arc.start, arc.mid, arc.end) = (id, start, mid, end);
        pack_any(&arc, "kiapi.board.types.Arc")
    } else {
        let mut track = build_track("GND", 1, layer, 0.25, 0.0, 0.0, 0.0, 0.0);
        (track.id, track.start, track.end) = (id, start, end);
        pack_any(&track, "kiapi.board.types.Track")
    }
}

/// #1305: KiCad lists R1's pad 2 (F.Cu) as connected to the GND pour and to
/// all the copper the pour joins to it. Routed from the pad's centre: an
/// F.Cu track to a through via, an In1.Cu track on from the via, an F.Cu arc
/// and an F.Cu track on from the arc's end. Joined only through the pour: a
/// B.Cu track starting under the arc's end, where no via joins the layers,
/// and a B.Cu track elsewhere. Copper further from the pad is listed first,
/// as KiCad's list can put it.
fn hold_copper_routed_and_through_the_pour(served: &ServedSync) {
    use copperpour_ipc::builders::vec2;
    use copperpour_ipc::proto::kiapi::board::types::{Pad, Via};
    let via = via_on("via-routed", "GND");
    let at_via = Via::decode(via.value.as_slice()).unwrap().position;
    let at_pad = Pad::decode(r1_pad("2").value.as_slice()).unwrap().position;
    let arc_end = Some(vec2(100.5, 60.0));
    let copper = vec![
        gnd_copper(
            "track-after-arc",
            "F.Cu",
            arc_end,
            None,
            Some(vec2(100.5, 70.0)),
        ),
        gnd_copper(
            "track-inner-via",
            "In1.Cu",
            at_via,
            None,
            Some(vec2(130.0, 100.0)),
        ),
        gnd_copper(
            "arc-routed",
            "F.Cu",
            at_pad,
            Some(vec2(105.0, 55.0)),
            arc_end,
        ),
        gnd_copper(
            "track-under",
            "B.Cu",
            arc_end,
            None,
            Some(vec2(110.0, 60.0)),
        ),
        gnd_copper("track-routed", "F.Cu", at_pad, None, at_via),
        gnd_copper(
            "track-pour",
            "B.Cu",
            Some(vec2(1.0, 1.0)),
            None,
            Some(vec2(2.0, 1.0)),
        ),
    ];
    *served.tracks.lock().unwrap() = copper.clone();
    *served.vias.lock().unwrap() = vec![via.clone()];
    let mut listed = vec![
        zone_item(GND_POUR),
        copper[0].clone(),
        copper[1].clone(),
        via,
    ];
    listed.extend(copper[2..].iter().cloned());
    served
        .connected
        .lock()
        .unwrap()
        .insert(pad_kiid(r1_pad("2")), listed);
}

/// #1305: KiCad 10.0.8's `GetConnectedItems` reply for R1's pad 1 under a
/// filled F.Cu GND zone (`issue_1305_ipc.README.md`) lists the zone, a track
/// from the pad's centre to a through via, the via, a track from the via to
/// R3's pad, and R2's track, which reaches the pad only through the zone.
/// Only R2's track is left to inspect.
#[test]
fn kicad_lists_copper_joined_to_a_pad_through_a_zone_with_the_routed_copper() {
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    let r1 = FootprintInstance::decode(
        include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_1305_r1.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let pad = r1
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|child| copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad"))
        .map(|child| Pad::decode(child.value.as_slice()).unwrap())
        .find(|pad| pad.number == "1")
        .unwrap();
    let listed = copperpour_ipc::proto::kiapi::common::commands::GetItemsResponse::decode(
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/issue_1305_r1_pad_1_connected.ipc.bin"
        )
        .as_slice(),
    )
    .unwrap()
    .items;

    let (routed, to_inspect) = super::super::live_board::split_by_route(&pad, &listed).unwrap();

    let kiids = |kiids: &[&str]| kiids.iter().map(|kiid| kiid.to_string()).collect();
    assert_eq!(
        routed,
        kiids(&[
            "3a9b8be2-8aea-4ea1-968d-5677f22ee609",
            "5fced306-fc85-4e64-9624-af77eb8a79d0",
            "8bd71cc0-d487-44ea-84d0-41236afe783c",
        ])
    );
    assert_eq!(to_inspect, kiids(&["41d5e944-fee4-47f2-9bb8-77a020852a38"]));
}

/// #1305: R1's pad 2 moves off GND, which R2's pad 2 keeps. Only the copper
/// routed to the pad is named to reroute; the two tracks the GND pour alone
/// joins to it are counted in one note asking for inspection.
#[tokio::test]
async fn copper_joined_to_a_pad_only_through_a_zone_is_not_named_to_reroute() {
    let served = ServedSync::holding(HeldBoard {
        footprints: vec![schematic_backed_resistor(), r2_on_the_power_sheet()],
        zones: vec![zone_item(GND_POUR)],
        nets: vec!["VCC", "GND"],
    })
    .await;
    served.hold_drc_report(r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#);
    hold_copper_routed_and_through_the_pour(&served);

    let (applied, named) = copper_named_after(&served, &netlist_r1_leaving_gnd_r2_keeps()).await;

    let r1 = |code: &str, kiid: serde_json::Value| {
        [
            json!(code),
            json!("R1"),
            json!({ "pad": "2", "from": "GND", "to": "NEW_NET" }),
            kiid,
        ]
    };
    assert_eq!(
        named,
        vec![
            r1("connected_copper_through_zone", json!(null)),
            r1("connected_copper_on_old_net", json!("arc-routed")),
            r1("connected_copper_on_old_net", json!("track-after-arc")),
            r1("connected_copper_on_old_net", json!("track-inner-via")),
            r1("connected_copper_on_old_net", json!("track-routed")),
            r1("connected_copper_on_old_net", json!("via-routed")),
        ],
        "{applied:#}"
    );
    let counted = applied["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|note| note["code"] == "connected_copper_through_zone")
        .unwrap();
    assert_eq!(
        counted["message"],
        "2 track, arc or via item(s) KiCad connected to R1 pad 2 before the update, through a \
         copper zone or by a route this check cannot follow from the pad's centre, are still on \
         'GND'; inspect them for a direct route to the pad",
        "{counted:#}"
    );
    // The kind the note names is the item's own.
    for (kiid, kind) in [("arc-routed", "arc"), ("track-routed", "track")] {
        let note = applied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|note| note["kiid"] == kiid)
            .unwrap();
        assert!(
            note["message"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{kind} {kiid} ")),
            "{note:#}"
        );
    }
}

/// #1305: R1 has a second pad numbered 2, as a thermal pad often is, and
/// both move off GND, which R2's pad 2 keeps. KiCad lists the GND pour and
/// a track for each; the track starts at the first pad's centre, so it is
/// routed to that pad and only pour-joined to the second. It is named once
/// to reroute and not counted for inspection as well.
#[tokio::test]
async fn copper_routed_to_one_of_two_same_numbered_pads_is_not_counted_to_inspect() {
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    use copperpour_ipc::proto::kiapi::common::types::Kiid;
    let mut r1 = FootprintInstance::decode(schematic_backed_resistor().value.as_slice()).unwrap();
    let mut second = Pad::decode(r1_pad("2").value.as_slice()).unwrap();
    second.id = Some(Kiid {
        value: "R1-pad-2-second".to_string(),
    });
    second.position = Some(copperpour_ipc::builders::vec2(100.5, 52.0));
    r1.definition
        .as_mut()
        .unwrap()
        .items
        .push(copperpour_ipc::builders::pack_any(
            &second,
            "kiapi.board.types.Pad",
        ));
    let served = ServedSync::holding(HeldBoard {
        footprints: vec![
            copperpour_ipc::builders::pack_any(&r1, "kiapi.board.types.FootprintInstance"),
            r2_on_the_power_sheet(),
        ],
        zones: vec![zone_item(GND_POUR)],
        nets: vec!["VCC", "GND"],
    })
    .await;
    served.hold_drc_report(r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#);
    let at_pad = Pad::decode(r1_pad("2").value.as_slice()).unwrap().position;
    let routed = gnd_copper(
        "track-routed",
        "F.Cu",
        at_pad,
        None,
        Some(copperpour_ipc::builders::vec2(100.5, 40.0)),
    );
    *served.tracks.lock().unwrap() = vec![routed.clone()];
    for pad in [pad_kiid(r1_pad("2")), "R1-pad-2-second".to_string()] {
        served
            .connected
            .lock()
            .unwrap()
            .insert(pad, vec![zone_item(GND_POUR), routed.clone()]);
    }

    let (applied, named) = copper_named_after(&served, &netlist_r1_leaving_gnd_r2_keeps()).await;

    assert_eq!(
        named,
        vec![[
            json!("connected_copper_on_old_net"),
            json!("R1"),
            json!({ "pad": "2", "from": "GND", "to": "NEW_NET" }),
            json!("track-routed"),
        ]],
        "{applied:#}"
    );
}

/// #1305, #1249: R1's pad 2 leaves GND, which leaves the schematic, and the
/// GND pour alone joins a track to it. KiCad's commit-time connectivity does
/// not follow a zone (`SearchClusters( CSM_PROPAGATE )`, KiCad 10.0.8), and
/// whether the track meets the pad by another route is not known, so the
/// plan leaves it, and it is named as on a net that left the schematic as
/// well as counted, whether R2's pad 2 takes another net or R1 is GND's only
/// pad.
#[tokio::test]
async fn zone_joined_copper_on_a_net_that_left_is_named() {
    let split = ServedSync::holding(HeldBoard {
        footprints: vec![schematic_backed_resistor(), r2_on_the_power_sheet()],
        zones: vec![zone_item(GND_POUR)],
        nets: vec!["VCC", "GND"],
    })
    .await;
    let alone = served_r1_under_the_gnd_pour().await;
    for (served, netlist) in [
        (&split, netlist_r1_and_r2_leaving_gnd()),
        (&alone, netlist_moving_off("GND")),
    ] {
        served.hold_drc_report(r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#);
        *served.tracks.lock().unwrap() = vec![track_on("track-pour", "GND")];
        served.connected.lock().unwrap().insert(
            pad_kiid(r1_pad("2")),
            vec![zone_item(GND_POUR), track_on("track-pour", "GND")],
        );

        let (applied, named) = copper_named_after(served, &netlist).await;

        assert_eq!(track_moves(&applied), [], "{applied:#}");
        assert_eq!(
            named,
            vec![
                [
                    json!("connected_copper_through_zone"),
                    json!("R1"),
                    json!({ "pad": "2", "from": "GND", "to": "NEW_NET" }),
                    json!(null),
                ],
                [
                    json!("track_net_not_in_schematic"),
                    json!(null),
                    json!(null),
                    json!("track-pour"),
                ],
            ],
            "{applied:#}"
        );
    }
}

/// #1249, the case KiCad 10.0.8 was seen to differ on (#1224): R1's pad 2
/// leaves GND, its only pad, and GND leaves the schematic. A track on GND
/// that is not connected to the pad (on a layer the pad lacks) is not moved
/// by KiCad's connectivity, and KiCad's Update PCB removes GND and leaves the
/// track on no net, and an arc beside it. The dry run lists them, the apply
/// moves them there in its commit and reads them back, and names nothing.
/// The track on VCC, still in the schematic, stays.
///
/// A track left on a net no pad holds, as when a footprint was deleted in
/// the editor, goes to no net on the next sync though nothing else changes.
#[tokio::test]
async fn a_track_on_a_net_kicad_removes_goes_to_no_net() {
    use copperpour_ipc::builders::vec2;
    let served = served_r1_under_the_gnd_pour().await;
    // Listed first, so the readback must find each moved item by its KIID.
    *served.tracks.lock().unwrap() = vec![
        track_on("track-vcc", "VCC"),
        track_on("track-gnd", "GND"),
        gnd_copper(
            "arc-gnd",
            "B.Cu",
            Some(vec2(1.0, 1.0)),
            Some(vec2(2.0, 2.0)),
            Some(vec2(3.0, 1.0)),
        ),
    ];
    let netlist = netlist_moving_off("GND");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    let moves = vec![
        move_of("zone", &pour_kiid(), "GND", "NEW_NET"),
        move_of("track", "track-gnd", "GND", ""),
        move_of("arc", "arc-gnd", "GND", ""),
    ];
    assert_eq!(copper_moves(&plan), moves, "{plan:#}");

    let (is_error, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert!(!is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(copper_moves(&applied), moves, "{applied:#}");
    assert_eq!(
        applied["coverage"]["copper_net_changes"],
        json!({ "planned": 3, "applied": 3 }),
        "{applied:#}"
    );
    // One commit carries the footprint and the copper.
    assert_eq!(served.sent("BeginCommit"), 1);
    assert_eq!(served.sent("EndCommit"), 1);
    let held = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(kiid, net)| (kiid.to_string(), net.to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        held_track_nets(&served),
        held(&[("track-vcc", "VCC"), ("track-gnd", ""), ("arc-gnd", "")])
    );
    assert!(
        !applied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| {
                note["code"] == "track_net_not_in_schematic"
                    || note["code"] == "board_readback_differs"
            }),
        "{applied:#}"
    );
    assert_eq!(applied["outcome"]["status"], "complete");

    served
        .tracks
        .lock()
        .unwrap()
        .push(track_on("track-orphan", "ORPHAN"));
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["changes"], json!([]), "{plan:#}");
    let orphan = vec![move_of("track", "track-orphan", "ORPHAN", "")];
    assert_eq!(copper_moves(&plan), orphan, "{plan:#}");
    let (is_error, applied) = served
        .sync(
            &netlist,
            json!({ "dry_run": false, "expected_plan_revision": plan["plan_revision"] }),
        )
        .await;
    assert!(!is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(copper_moves(&applied), orphan, "{applied:#}");
    // Read back, though no pad net change was acknowledged.
    assert_eq!(
        applied["coverage"]["copper_net_changes"],
        json!({ "planned": 1, "applied": 1 }),
        "{applied:#}"
    );
    assert_eq!(
        held_track_nets(&served),
        held(&[
            ("track-vcc", "VCC"),
            ("track-gnd", ""),
            ("arc-gnd", ""),
            ("track-orphan", "")
        ])
    );
}

/// #1249: R1's pin 2 leaves the symbol, so its pad, GND's only one, takes
/// no net. A pad on no net is no origin for KiCad's connectivity
/// (`CN_CLUSTER::Add`), so the track routed to it stays on GND, which
/// KiCad's Update PCB removes: the plan moves the track to no net.
#[tokio::test]
async fn copper_routed_only_to_a_pad_that_loses_its_net_goes_to_no_net() {
    let served = served_r1_under_the_gnd_pour().await;
    let track = track_on("track-routed", "GND");
    *served.tracks.lock().unwrap() = vec![track.clone()];
    served
        .connected
        .lock()
        .unwrap()
        .insert(pad_kiid(r1_pad("2")), vec![track]);
    let netlist = netlist_moving_off("GND")
        .replace(r#" (pin (num "2"))"#, "")
        .replace(
            "\n    (net (code \"2\") (name \"NEW_NET\") (class \"Default\")\n      (node (ref \"R1\") (pin \"2\") (pintype \"passive\")))))",
            "))",
        );

    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;

    assert_eq!(
        acknowledged,
        json!([{"reference": "R1", "pad": "2", "from": "GND", "to": ""}])
    );
    assert_eq!(
        track_moves(&plan),
        [move_of("track", "track-routed", "GND", "")],
        "{plan:#}"
    );
}

/// #1224: KiCad 10.0.0 answers `GetConnectedItems` as unhandled. The dry
/// run says the check could not run and, not knowing whether KiCad's commit
/// moves the track on GND with R1's pad, leaves it (#1249). The apply still
/// reports the routed copper and names the track left on GND, which left
/// the schematic.
#[tokio::test]
async fn on_kicad_10_0_0_the_apply_notes_the_unchecked_copper_and_keeps_its_tally() {
    let served = served_r1_under_the_gnd_pour().await;
    served.report_kicad_version(10, 0, 0);
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CommandUnready(
        "GetConnectedItems",
        copperpour_ipc::proto::kiapi::common::ApiStatusCode::AsUnhandled,
    ));
    served
        .tracks
        .lock()
        .unwrap()
        .push(track_on("track-gnd", "GND"));
    let netlist = netlist_moving_off("GND");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(track_moves(&plan), [], "{plan:#}");
    assert!(
        plan["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["code"] == "connected_copper_unchecked"),
        "{plan:#}"
    );

    let (_, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert!(
        applied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["code"] == "connected_copper_unchecked"),
        "{applied:#}"
    );
    assert_eq!(
        applied["routed_copper"].as_array().unwrap().len(),
        2,
        "{applied:#}"
    );
    assert!(
        applied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| {
                note["code"] == "track_net_not_in_schematic" && note["kiid"] == "track-gnd"
            }),
        "{applied:#}"
    );
}

/// #1224: a pad KiCad lists without a KIID, or copper KiCad lists as
/// connected to it without one, leaves the copper check incomplete, not
/// empty: the apply says so and still reports the routed copper.
#[tokio::test]
async fn an_identity_kicad_leaves_out_leaves_the_copper_check_unchecked() {
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    for pad_has_kiid in [true, false] {
        let served = served_r1_under_the_gnd_pour().await;
        let r1_pad_2 = pad_kiid(r1_pad("2"));
        served
            .connected
            .lock()
            .unwrap()
            .insert(r1_pad_2, vec![track_on("", "GND")]);
        if !pad_has_kiid {
            let mut r1 =
                FootprintInstance::decode(schematic_backed_resistor().value.as_slice()).unwrap();
            for child in &mut r1.definition.as_mut().unwrap().items {
                if copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
                    let mut pad = Pad::decode(child.value.as_slice()).unwrap();
                    if pad.number == "2" {
                        pad.id = None;
                        *child = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
                    }
                }
            }
            served.held.lock().unwrap()[0] =
                copperpour_ipc::builders::pack_any(&r1, "kiapi.board.types.FootprintInstance");
        }
        let netlist = netlist_moving_off("GND");
        let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;

        let (_, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

        assert_eq!(applied["status"], "applied", "{applied:#}");
        assert!(
            applied["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|note| note["code"] == "connected_copper_unchecked"
                    && note["message"].as_str().unwrap().contains("without a KIID")),
            "{applied:#}"
        );
        assert_eq!(
            applied["routed_copper"].as_array().unwrap().len(),
            2,
            "{applied:#}"
        );
    }
}

/// #1224: a pad on no net before leaves no old net, so its change is not
/// looked up or checked.
#[test]
fn a_pad_wired_from_no_net_has_no_old_net_to_check() {
    let mut plan = plan_adding(Vec::new());
    let mut note = conflict(
        "routed_pad_net_change_acknowledged",
        String::new(),
        Some("R1"),
    );
    note.net_change = Some(NetChange {
        pad: "1".to_string(),
        from: String::new(),
        to: "VCC".to_string(),
    });
    plan.diagnostics.push(note);

    assert_eq!(acknowledged_changes(&plan), []);
}

/// #1224: with only R1's pad 2, wired from no net onto GND, acknowledged, a
/// copper read that fails after the commit leaves the apply unchecked, but
/// there was no old net to check, so `connected_copper_unchecked` is not
/// reported.
#[tokio::test]
async fn a_pad_wired_from_no_net_reports_no_skipped_old_net_check() {
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    let served = served_r1_under_the_gnd_pour().await;
    let mut r1 = FootprintInstance::decode(schematic_backed_resistor().value.as_slice()).unwrap();
    for child in &mut r1.definition.as_mut().unwrap().items {
        if copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
            let mut pad = Pad::decode(child.value.as_slice()).unwrap();
            if pad.number == "2" {
                pad.net = None;
                *child = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
            }
        }
    }
    served.held.lock().unwrap()[0] =
        copperpour_ipc::builders::pack_any(&r1, "kiapi.board.types.FootprintInstance");
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::PostCommitMissingTraces);
    // No net is renamed: the netlist keeps R1's pad 2 on GND.
    let netlist = netlist_moving_off("NO_SUCH_NET");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(
        acknowledged,
        json!([{"reference": "R1", "pad": "2", "from": "", "to": "GND"}])
    );

    let (is_error, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert!(is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(applied["outcome"]["status"], "partial", "{applied:#}");
    let notes = applied["diagnostics"].as_array().unwrap();
    assert!(
        notes
            .iter()
            .any(|note| note["code"] == "acknowledged_apply_unchecked"
                && note["message"].as_str().unwrap().contains("GetItems")),
        "{applied:#}"
    );
    assert!(
        !notes
            .iter()
            .any(|note| note["code"] == "connected_copper_unchecked"),
        "{applied:#}"
    );
}

/// #38: the acknowledged plan applies only with its own revision and its
/// acknowledgement. The conflict's revision is stale for it, and its
/// revision without the acknowledgement is the conflict again; neither
/// opens a commit.
#[tokio::test]
async fn an_acknowledged_plan_applies_only_with_its_revision_and_acknowledgement() {
    let served = served_r1_under_the_gnd_pour().await;
    let netlist = netlist_moving_off("GND");
    let refused = served.dry_run(&netlist).await;
    let acknowledged = acknowledging_each(&refused);
    let (_, plan) = served
        .sync(
            &netlist,
            serde_json::json!({ "acknowledged_net_changes": acknowledged }),
        )
        .await;
    assert_ne!(plan["plan_revision"], refused["plan_revision"]);

    for (arguments, code) in [
        (
            serde_json::json!({
                "dry_run": false,
                "expected_plan_revision": refused["plan_revision"],
                "acknowledged_net_changes": acknowledged,
            }),
            "stale_plan_revision",
        ),
        (
            serde_json::json!({
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"],
            }),
            "routed_pad_net_change",
        ),
    ] {
        let (_, body) = served.sync(&netlist, arguments).await;
        assert_eq!(body["status"], "conflict", "{body:#}");
        assert!(
            body["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| diagnostic["code"] == code),
            "{body:#}"
        );
    }
    assert_eq!(served.sent("BeginCommit"), 0);
    assert_eq!(held_r1_pad_2(&served).as_deref(), Some("GND"));
}

/// #38: the commit stands when DRC cannot run after it. The response is
/// `applied`, flagged as an error, and says not to apply the plan again.
#[tokio::test]
async fn a_check_that_fails_after_the_commit_is_reported_on_the_applied_response() {
    let served = served_r1_under_the_gnd_pour().await;
    std::fs::remove_file(&served.drc_report).unwrap();
    let netlist = netlist_moving_off("GND");
    let acknowledged = acknowledging_each(&served.dry_run(&netlist).await);
    let (_, plan) = served
        .sync(
            &netlist,
            serde_json::json!({ "acknowledged_net_changes": acknowledged }),
        )
        .await;

    let (is_error, applied) = served
        .sync(
            &netlist,
            serde_json::json!({
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"],
                "acknowledged_net_changes": acknowledged,
            }),
        )
        .await;

    assert!(is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(served.sent("EndCommit"), 1);
    assert_eq!(held_r1_pad_2(&served).as_deref(), Some("NEW_NET"));
    let last = applied["diagnostics"].as_array().unwrap().last().unwrap();
    assert_eq!(last["code"], "acknowledged_apply_unchecked", "{applied:#}");
    assert_eq!(applied["outcome"]["status"], "partial");
    assert_eq!(applied["outcome"]["requested"], 3);
    assert_eq!(applied["outcome"]["completed"], 2);
    assert!(
        last["message"]
            .as_str()
            .unwrap()
            .contains("Do not apply this plan again"),
        "{applied:#}"
    );
    assert!(applied.get("drc").is_none(), "{applied:#}");
    assert_eq!(applied["routed_copper"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn sync_does_not_run_post_apply_drc_on_a_different_board_snapshot() {
    let served = served_r1_under_the_gnd_pour().await;
    assert!(
        served.drc_report.is_file(),
        "the test CLI has a usable DRC report"
    );
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::PostCommitWrongBoard);
    let netlist = netlist_moving_off("GND");
    let acknowledged = acknowledging_each(&served.dry_run(&netlist).await);
    let request = json!({"acknowledged_net_changes": acknowledged});
    let (_, plan) = served.sync(&netlist, request.clone()).await;
    let mut apply = request;
    apply["dry_run"] = json!(false);
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    let (is_error, applied) = served.sync(&netlist, apply).await;

    assert!(is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["outcome"]["status"], "partial");
    assert!(applied.get("drc").is_none());
    let note = applied["diagnostics"].as_array().unwrap().last().unwrap();
    assert_eq!(note["code"], "acknowledged_apply_unchecked");
    assert!(
        note["message"]
            .as_str()
            .unwrap()
            .contains("different or missing document")
    );
    assert_eq!(held_r1_pad_2(&served).as_deref(), Some("NEW_NET"));
    assert_eq!(served.sent("EndCommit"), 1);
}

#[tokio::test]
async fn a_missing_post_apply_copper_or_drc_result_does_not_count_as_checked() {
    for (fault, report, reason) in [
        (
            Some(SyncReplyFault::PostCommitMissingTraces),
            None,
            "GetItems",
        ),
        (
            None,
            Some(
                r#"{"violations":[{"type":"clearance","description":"Example clearance","severity":"error","items":[]}],"unconnected_items":[]}"#,
            ),
            "no schematic parity result",
        ),
        (
            None,
            Some(r#"{"violations":[],"schematic_parity":[]}"#),
            "no unconnected-items result",
        ),
    ] {
        let served = served_r1_under_the_gnd_pour().await;
        *served.reply_fault.lock().unwrap() = fault;
        if let Some(report) = report {
            served.hold_drc_report(report);
        }
        let netlist = netlist_moving_off("GND");
        let acknowledged = acknowledging_each(&served.dry_run(&netlist).await);
        let request = json!({"acknowledged_net_changes": acknowledged});
        let (_, plan) = served.sync(&netlist, request.clone()).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        let mut apply = request;
        apply["dry_run"] = json!(false);
        apply["expected_plan_revision"] = plan["plan_revision"].clone();
        let (is_error, applied) = served.sync(&netlist, apply).await;

        assert!(is_error, "{applied:#}");
        assert_eq!(applied["status"], "applied");
        // The fault's track on GND, which KiCad removes, was moved to no
        // net, and cannot be read back (#1249).
        let outcome = if fault.is_some() {
            "uncertain"
        } else {
            "partial"
        };
        assert_eq!(applied["outcome"]["status"], outcome, "{applied:#}");
        match reason {
            "no schematic parity result" => {
                assert_eq!(applied["drc"]["violations"], 1);
                assert!(applied["drc"]["schematic_parity_violations"].is_null());
                assert_eq!(applied["drc"]["clean"], false);
                assert_eq!(applied["routed_copper"].as_array().unwrap().len(), 2);
            }
            "no unconnected-items result" => {
                assert!(applied["drc"]["unconnected_items"].is_null());
                assert_eq!(applied["drc"]["schematic_parity_violations"], 0);
                assert_eq!(applied["drc"]["clean"], false);
                assert_eq!(applied["routed_copper"].as_array().unwrap().len(), 2);
            }
            _ => {
                assert!(applied.get("routed_copper").is_none());
                // #1224: the copper check could not run either.
                assert!(
                    applied["diagnostics"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|note| note["code"] == "connected_copper_unchecked")
                );
                assert_eq!(applied["drc"]["violations"], 1);
                assert_eq!(applied["drc"]["clean"], false);
                assert_eq!(applied["drc"]["project_rules_applied"], true);
            }
        }
        assert_eq!(applied["outcome"]["requested"], 3);
        assert_eq!(applied["outcome"]["completed"], 2);
        assert_eq!(applied["outcome"]["failed"], 1);
        let note = applied["diagnostics"].as_array().unwrap().last().unwrap();
        assert_eq!(note["code"], "acknowledged_apply_unchecked");
        assert!(
            note["message"].as_str().unwrap().contains(reason),
            "{applied:#}"
        );
        assert_eq!(held_r1_pad_2(&served).as_deref(), Some("NEW_NET"));
        assert_eq!(served.sent("EndCommit"), 1);
    }
}

/// A zone with an unreadable net makes the routing tally unavailable on
/// either side of the commit, even if the other reply includes that zone.
#[tokio::test]
async fn a_zone_with_an_unreadable_net_leaves_the_routing_tally_unchecked() {
    let netlist = netlist_moving_off("GND");
    for (before, after, phase, outcome, planned) in [
        (
            pour_without_a_net(),
            pour_on("NEW_NET"),
            "before the commit",
            "partial",
            1,
        ),
        (
            zone_item(GND_POUR),
            pour_without_a_net(),
            "after the commit",
            "uncertain",
            2,
        ),
    ] {
        let zone_kiid = copper_kiid(&before);
        assert_eq!(zone_kiid, copper_kiid(&after));
        let served = ServedSync::holding(HeldBoard {
            footprints: vec![schematic_backed_resistor()],
            zones: vec![before],
            nets: vec!["VCC", "GND"],
        })
        .await;
        *served.vias.lock().unwrap() = vec![via_on("via-gnd", "GND")];
        served.list_zones_after_commit(vec![after]);
        served.hold_drc_report(
            r#"{"violations":[{"type":"clearance","description":"Example clearance","severity":"error","items":[]}],"unconnected_items":[],"schematic_parity":[]}"#,
        );
        let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        assert_eq!(acknowledged.as_array().map(Vec::len), Some(1));
        let (is_error, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

        assert!(is_error, "{applied:#}");
        assert_eq!(applied["status"], "applied");
        assert_eq!(applied["outcome"]["status"], outcome);
        assert_eq!(
            applied["coverage"]["copper_net_changes"]["planned"],
            planned
        );
        assert_eq!(applied["coverage"]["copper_net_changes"]["applied"], 1);
        let notes = applied["diagnostics"].as_array().unwrap();
        assert!(
            !notes.iter().any(|note| {
                note["code"] == "board_readback_differs" && note["kiid"] == zone_kiid
            })
        );
        assert_eq!(
            notes.iter().any(|note| {
                note["code"] == "apply_readback_unchecked" && note["kiid"] == zone_kiid
            }),
            outcome == "uncertain",
            "{applied:#}"
        );
        let last = applied["diagnostics"].as_array().unwrap().last().unwrap();
        assert_eq!(last["code"], "acknowledged_apply_unchecked", "{applied:#}");
        assert!(
            last["message"].as_str().unwrap().contains(phase),
            "{applied:#}"
        );
        assert!(applied.get("routed_copper").is_none(), "{applied:#}");
        assert_eq!(applied["drc"]["violations"], 1);
        assert_eq!(applied["outcome"]["completed"], 2);
        assert_eq!(held_r1_pad_2(&served).as_deref(), Some("NEW_NET"));
        assert_eq!(served.sent("EndCommit"), 1);
    }
}

/// #38: an acknowledgement missing a field, or carrying one it does not
/// have, is refused before anything is read.
#[tokio::test]
async fn a_malformed_acknowledgement_is_an_invalid_argument() {
    let served = served_r1_under_the_gnd_pour().await;
    for acknowledged in [
        serde_json::json!([{ "reference": "R1", "pad": "2", "from": "GND" }]),
        serde_json::json!([{
            "reference": "R1", "pad": "2", "from": "GND", "to": "NEW_NET", "code": "x"
        }]),
        serde_json::json!({ "reference": "R1" }),
    ] {
        let (is_error, refused) = served
            .sync(
                &netlist_moving_off("GND"),
                serde_json::json!({ "acknowledged_net_changes": acknowledged }),
            )
            .await;
        assert!(is_error, "{refused:#}");
        assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
        assert!(
            refused["error"]["field"]
                .as_str()
                .unwrap()
                .starts_with("acknowledged_net_changes"),
            "{refused:#}"
        );
    }
    assert_eq!(served.sent("GetItems"), 0);
}

/// The handler refuses a malformed acknowledgement itself, for a caller
/// that reaches it without the served schema.
#[tokio::test]
async fn the_handler_refuses_a_malformed_acknowledgement_itself() {
    let context = ToolContext::new(
        crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );
    for acknowledged in [
        serde_json::json!([{ "reference": "R1", "pad": "2" }]),
        serde_json::json!([{
            "reference": "R1", "pad": "2", "from": "GND", "to": "NEW_NET", "code": "x"
        }]),
    ] {
        let result = handle_update_pcb_from_schematic(
            &serde_json::json!({
                "schematic": "/absent/carrier.kicad_sch",
                "board": "/absent/carrier.kicad_pcb",
                "acknowledged_net_changes": acknowledged,
            }),
            &context,
        )
        .await
        .unwrap();

        assert!(result.is_error);
        let ToolContent::Text { text } = &result.content[0] else {
            panic!("the refusal is JSON text");
        };
        let refused: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
        assert_eq!(
            refused["error"]["field"], "acknowledged_net_changes",
            "{refused:#}"
        );
    }
}

/// #862 through `tools/call`: GND leaves the schematic as R1's pad 2
/// moves to NEW_NET. The plan moves the via on GND and the pour with it,
/// the via on VCC stays, and the apply sends them in the sync's commit.
#[tokio::test]
async fn the_vias_and_pour_of_a_renamed_net_move_in_the_same_commit() {
    let served = served_with_gnd_copper().await;
    let netlist = netlist_moving_off("GND");

    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(
        copper_moves(&plan),
        [
            move_of("via", "via-gnd", "GND", "NEW_NET"),
            move_of("zone", &pour_kiid(), "GND", "NEW_NET"),
        ],
        "{plan:#}"
    );
    assert_eq!(plan["coverage"]["copper_net_changes"]["planned"], 2);

    // A second inventory would describe a different editor state and could
    // contradict the confirmed move. Verify and count the same observation.
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::PostCommitSecondViaInventoryDiffers);
    let (is_error, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;
    assert!(!is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(applied["coverage"]["copper_net_changes"]["applied"], 2);
    assert_eq!(
        applied["routed_copper"],
        json!([
            {"net": "GND", "before_count": 2, "after_count": 0},
            {"net": "NEW_NET", "before_count": 0, "after_count": 2},
        ])
    );
    assert!(
        !applied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["code"] == "board_readback_differs"),
        "{applied:#}"
    );
    assert_eq!(served.sent("BeginCommit"), 1);
    assert_eq!(
        held_copper_nets(&served),
        BTreeMap::from([
            ("via-gnd".to_string(), "NEW_NET".to_string()),
            ("via-vcc".to_string(), "VCC".to_string()),
            (pour_kiid(), "NEW_NET".to_string()),
        ])
    );
}

/// The apply sends the footprints before the copper, so a via whose teardrop
/// settings this KiCad would erase refuses the plan, before any write (#2111).
#[tokio::test]
async fn a_plan_that_would_erase_a_vias_teardrop_settings_is_refused() {
    use copperpour_ipc::proto::kiapi::board::types::Via;
    let served = served_with_gnd_copper().await;
    // As KiCad before 10.0.7 sends them.
    for item in served.vias.lock().unwrap().iter_mut() {
        let mut via = Via::decode(item.value.as_slice()).unwrap();
        via.teardrop = None;
        item.value = via.encode_to_vec();
    }
    let netlist = netlist_moving_off("GND");
    let (ready, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(ready["status"], "ready", "{ready:#}");
    let text = served.board_text.lock().unwrap().clone();
    served.hold_board_text(&format!(
        "{}(via (teardrops (enabled yes)) (uuid \"via-gnd\")))",
        text.trim_end().strip_suffix(')').unwrap()
    ));

    let (plan, _) = acknowledged_dry_run(&served, &netlist).await;
    let (is_error, applied) = apply_acknowledged(&served, &netlist, &ready, &acknowledged).await;

    assert!(is_error, "{applied:#}");
    for refused in [plan, applied] {
        assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused:#}");
        assert!(refused.to_string().contains("via-gnd"), "{refused:#}");
    }
    assert_eq!(served.sent("BeginCommit"), 0);
}

/// Its free flag KiCad before 10.0.7 resets as well; the plan goes through and
/// names the via, dry run and apply (#2149).
#[tokio::test]
async fn a_free_via_this_kicad_resets_is_named() {
    let served = served_with_gnd_copper().await;
    let text = served.board_text.lock().unwrap().clone();
    served.hold_board_text(&format!(
        "{}(via (free yes) (uuid \"via-gnd\")))",
        text.trim_end().strip_suffix(')').unwrap()
    ));
    for item in served.vias.lock().unwrap().iter_mut() {
        let mut via =
            copperpour_ipc::proto::kiapi::board::types::Via::decode(&*item.value).unwrap();
        via.teardrop = None;
        item.value = via.encode_to_vec();
    }
    let netlist = netlist_moving_off("GND");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    let mut stale = plan.clone();
    stale["plan_revision"] = serde_json::json!("stale");
    let (_, stale) = apply_acknowledged(&served, &netlist, &stale, &acknowledged).await;
    assert_eq!(stale["status"], "conflict", "{stale:#}");
    assert!(stale.get("not_carried").is_none(), "{stale:#}");
    let (is_error, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;
    assert!(!is_error, "{applied:#}");
    for body in [plan, applied] {
        let named = body["not_carried"].to_string();
        assert!(
            named.contains("free setting of via(s) via-gnd:"),
            "{body:#}"
        );
    }
}

#[tokio::test]
async fn sync_needs_the_planned_and_observed_copper_inventories() {
    let netlist = netlist_moving_off("GND");
    for (fault, after_commit) in [
        (SyncReplyFault::PlanningMissingViaInventory, false),
        (SyncReplyFault::PostCommitWrongViaInventoryBoard, true),
    ] {
        let served = served_with_gnd_copper().await;
        let before = std::fs::read(&served.board).unwrap();
        let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        assert_eq!(copper_moves(&plan).len(), 2);
        *served.reply_fault.lock().unwrap() = Some(fault);
        let (is_error, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;
        assert!(is_error, "{applied:#}");
        assert_eq!(applied["coverage"]["copper_net_changes"]["applied"], 0);
        assert_eq!(std::fs::read(&served.board).unwrap(), before);
        if after_commit {
            assert_eq!(applied["status"], "applied");
            assert_eq!(applied["outcome"]["status"], "uncertain");
            assert_eq!(applied["outcome"]["retry"]["scope"], "inspect_target");
            assert_eq!(held_copper_nets(&served)["via-gnd"], "NEW_NET");
            assert!(applied.get("routed_copper").is_none(), "{applied:#}");
            assert_eq!(applied["drc"]["violations"], 1);
            assert_eq!(served.sent("EndCommit"), 1);
        } else {
            assert_eq!(applied["status"], "conflict");
            assert_eq!(applied["outcome"]["status"], "failed");
            assert!(
                applied["diagnostics"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("no GetItems response payload"),
                "{applied:#}"
            );
            assert_eq!(held_copper_nets(&served)["via-gnd"], "GND");
            assert_eq!(served.sent("BeginCommit"), 0);
            assert_eq!(served.sent("UpdateItems"), 0);
        }
    }
}

/// A zone first follows a pad KiCad's connectivity joins to it: the
/// mock says the pour touches R1's pad 1, which stays on VCC, so the
/// pour goes to VCC rather than to NEW_NET, where GND's pads went.
/// (A pad on a GND pour is on GND in a real board; the mock only shows
/// which source the plan takes the net from.)
#[tokio::test]
async fn a_zone_follows_the_pad_kicad_joins_to_it() {
    let served = served_with_gnd_copper().await;
    served
        .connected
        .lock()
        .unwrap()
        .insert(pour_kiid(), vec![r1_pad("1")]);
    let netlist = netlist_moving_off("GND");

    let (plan, _) = acknowledged_dry_run(&served, &netlist).await;

    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(
        copper_moves(&plan)[1],
        move_of("zone", &pour_kiid(), "GND", "VCC"),
        "{plan:#}"
    );
    assert!(served.sent("GetConnectedItems") >= 1);
}

/// KiCad before 10.0.1 cannot list a zone's pads: the zone follows the
/// net map, and a note says why.
#[tokio::test]
async fn an_older_kicad_moves_a_zone_by_the_net_map_with_a_note() {
    let served = served_with_gnd_copper().await;
    served.report_kicad_version(10, 0, 0);
    // Tracks on a schematic net or on no net cannot move, so the dry run
    // does not read the pad's connected copper either (#1249).
    *served.tracks.lock().unwrap() = vec![track_on("track-vcc", "VCC"), track_on("track-none", "")];
    served
        .connected
        .lock()
        .unwrap()
        .insert(pour_kiid(), vec![r1_pad("1")]);
    let netlist = netlist_moving_off("GND");

    let (plan, _) = acknowledged_dry_run(&served, &netlist).await;

    assert_eq!(
        copper_moves(&plan)[1],
        move_of("zone", &pour_kiid(), "GND", "NEW_NET"),
        "{plan:#}"
    );
    assert!(
        plan["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["code"] == "zone_pads_not_read"),
        "{plan:#}"
    );
    assert_eq!(served.sent("GetConnectedItems"), 0);
}

/// What the zones' pads say is part of the plan: a dry run that moved
/// the pour to VCC does not apply once it would go to NEW_NET.
#[tokio::test]
async fn the_plan_revision_covers_the_copper_moves() {
    let served = served_with_gnd_copper().await;
    served
        .connected
        .lock()
        .unwrap()
        .insert(pour_kiid(), vec![r1_pad("1")]);
    let netlist = netlist_moving_off("GND");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    served.connected.lock().unwrap().clear();

    let (_, refused) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert_eq!(refused["status"], "conflict", "{refused:#}");
    assert!(
        refused["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["code"] == "stale_plan_revision"),
        "{refused:#}"
    );
    assert_eq!(refused["copper_net_changes"], serde_json::json!([]));
    assert_eq!(held_copper_nets(&served)[&pour_kiid()], "GND");
}

/// #1249: which tracks KiCad's commit moves is part of the plan too: a dry
/// run that moved a track to no net does not apply once KiCad lists it as
/// connected to R1's pad, though no net's copper count changed.
#[tokio::test]
async fn the_plan_revision_covers_the_track_moves() {
    let served = served_r1_under_the_gnd_pour().await;
    *served.tracks.lock().unwrap() = vec![track_on("track-gnd", "GND")];
    let netlist = netlist_moving_off("GND");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(
        track_moves(&plan),
        [move_of("track", "track-gnd", "GND", "")],
        "{plan:#}"
    );
    served
        .connected
        .lock()
        .unwrap()
        .insert(pad_kiid(r1_pad("2")), vec![track_on("track-gnd", "GND")]);

    let (_, refused) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert_eq!(refused["status"], "conflict", "{refused:#}");
    assert!(
        refused["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["code"] == "stale_plan_revision"),
        "{refused:#}"
    );
    assert_eq!(served.sent("BeginCommit"), 0);
    assert_eq!(
        held_track_nets(&served),
        [("track-gnd".to_string(), "GND".to_string())]
    );
}

/// #1249: KiCad answering the read of R1's connected copper with no payload,
/// or with a message of another type, has not said the pad joins nothing:
/// the plan moves no track off GND and says why, and the apply that leaves
/// the track is partial.
#[tokio::test]
async fn a_connected_copper_reply_without_a_payload_moves_no_track() {
    for fault in [
        SyncReplyFault::CommandMissingPayload("GetConnectedItems"),
        SyncReplyFault::CommandWrongReplyType("GetConnectedItems"),
    ] {
        let served = ServedSync::holding(HeldBoard {
            footprints: vec![schematic_backed_resistor()],
            zones: Vec::new(),
            nets: vec!["VCC", "GND"],
        })
        .await;
        served.hold_drc_report(r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#);
        *served.tracks.lock().unwrap() = vec![track_on("track-gnd", "GND")];
        *served.reply_fault.lock().unwrap() = Some(fault);

        let netlist = netlist_moving_off("GND");
        let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;

        assert_eq!(plan["status"], "ready", "{plan:#}");
        assert_eq!(track_moves(&plan), [], "{plan:#}");
        assert!(
            plan["diagnostics"].as_array().unwrap().iter().any(|note| {
                note["code"] == "connected_copper_unchecked"
                    && note["message"]
                        .as_str()
                        .unwrap()
                        .contains("GetConnectedItems")
            }),
            "{fault:?}: {plan:#}"
        );

        let (_, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

        // The track it left is not known to be where KiCad leaves it.
        assert_eq!(applied["status"], "applied", "{applied:#}");
        assert_eq!(applied["outcome"]["status"], "partial", "{applied:#}");
        assert_eq!(
            held_track_nets(&served),
            [("track-gnd".to_string(), "GND".to_string())]
        );
    }
}

/// The board is read back after the commit: a via, zone or track (#1249)
/// KiCad left on its old net is reported, naming it.
#[tokio::test]
async fn copper_kicad_did_not_move_is_reported() {
    let served = served_with_gnd_copper().await;
    served
        .keeps_copper
        .store(true, std::sync::atomic::Ordering::SeqCst);
    *served.tracks.lock().unwrap() = vec![track_on("track-gnd", "GND")];
    let netlist = netlist_moving_off("GND");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;

    let (_, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert_eq!(applied["status"], "applied", "{applied:#}");
    let mut differs = applied["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|note| note["code"] == "board_readback_differs")
        .map(|note| note["kiid"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    differs.sort();
    let mut expected = vec!["via-gnd".to_string(), "track-gnd".to_string(), pour_kiid()];
    expected.sort();
    assert_eq!(differs, expected, "{applied:#}");
    // The message reads as one sentence: no run of a source line's
    // indentation inside it.
    for note in applied["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|note| note["code"] == "board_readback_differs")
    {
        let message = note["message"].as_str().unwrap();
        assert!(!message.contains("  "), "{message:?}");
        assert!(
            message.contains("reads back on 'GND' after the sync asked KiCad to move it to '"),
            "{message:?}"
        );
    }
    assert_eq!(applied["coverage"]["copper_net_changes"]["planned"], 3);
    assert_eq!(applied["coverage"]["copper_net_changes"]["applied"], 0);
}

/// A readback of the moved copper that fails after the commit refuses
/// nothing: the apply answers `applied`, with a note, as an error.
#[tokio::test]
async fn a_copper_readback_that_fails_after_the_commit_is_reported() {
    let served = served_with_gnd_copper().await;
    served
        .fails_copper_readback
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let netlist = netlist_moving_off("GND");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");

    let (is_error, applied) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert!(is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert!(
        applied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| {
                note["code"] == "apply_readback_unchecked"
                    && note["message"]
                        .as_str()
                        .unwrap()
                        .contains("the vias and zones it moved")
            }),
        "{applied:#}"
    );
    assert_eq!(
        held_copper_nets(&served)[&pour_kiid()],
        "NEW_NET",
        "the commit stands"
    );
}
