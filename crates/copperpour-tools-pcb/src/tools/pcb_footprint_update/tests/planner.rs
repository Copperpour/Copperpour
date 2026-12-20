use super::*;

#[test]
fn planner_skips_a_footprint_with_an_unrepresentable_property() {
    let (temp, board, items) = plan_fixture();
    let unsupported = KICAD_LIBRARY_FOOTPRINT.replace(
        "\t(property \"AssemblyVendor\" \"Example Assembly\"\n\t\t(at",
        "\t(property \"AssemblyVendor\" \"Example Assembly\"\n\t\t(future_clause yes)\n\t\t(at",
    );
    std::fs::write(
        temp.path().join("Test.pretty/Socket.kicad_mod"),
        unsupported,
    )
    .unwrap();

    let plan = plan_updates(
        &board,
        &items,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );

    assert_eq!(plan.status, PlanStatus::Noop);
    assert!(plan.prepared_items.is_empty());
    assert!(plan.changes.is_empty());
    assert!(plan.skipped_footprints.iter().any(|diagnostic| {
        diagnostic.code == "unsupported_library_footprint"
            && diagnostic.message.contains("AssemblyVendor")
            && diagnostic.message.contains("future_clause")
    }));
}

#[test]
fn filters_are_normalized_and_supplied_empty_arrays_select_nothing() {
    let filters = parse_filters(&serde_json::json!({
        "references": ["SW2", "SW1", "SW2"],
        "library_ids": ["Test:Socket", "Test:Socket"]
    }))
    .unwrap();
    assert_eq!(
        filters.references,
        Some(BTreeSet::from(["SW1".to_string(), "SW2".to_string()]))
    );
    assert_eq!(
        filters.library_ids,
        Some(BTreeSet::from(["Test:Socket".to_string()]))
    );

    let (_, board, items) = plan_fixture();
    let empty = plan_updates(
        &board,
        &items,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &parse_filters(&serde_json::json!({ "references": [] })).unwrap(),
        &kicad_10_0_8(),
    );
    assert_eq!(empty.status, PlanStatus::Noop);
    assert_eq!(empty.coverage.selected.planned, 0);
    assert!(empty.changes.is_empty());

    let malformed =
        parse_filters(&serde_json::json!({ "library_ids": ["not-a-library-id"] })).unwrap_err();
    assert_eq!(malformed.field, "library_ids");
    assert!(malformed.reason.contains("Library:Footprint"));
}

#[test]
fn planner_selects_deterministically_and_intersects_filters() {
    let (_temp, board, items) = plan_fixture();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let all = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );
    assert_eq!(all.status, PlanStatus::Ready);
    assert_eq!(all.coverage.selected.planned, 2);
    assert_eq!(all.coverage.changed.planned, 2);
    assert_eq!(all.coverage.skipped_unlinked.planned, 1);
    assert_eq!(
        all.changes
            .iter()
            .map(|change| change.reference.as_str())
            .collect::<Vec<_>>(),
        vec!["SW1", "SW2"]
    );

    let intersection = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &parse_filters(&serde_json::json!({
            "references": ["SW2"],
            "library_ids": ["Other:Socket"]
        }))
        .unwrap(),
        &kicad_10_0_8(),
    );
    assert_eq!(intersection.status, PlanStatus::Noop);
    assert_eq!(intersection.coverage.selected.planned, 0);
}

#[test]
fn planner_conflicts_on_missing_or_duplicate_selected_references() {
    let (_temp, board, mut items) = plan_fixture();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let missing = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &parse_filters(&serde_json::json!({ "references": ["SW404"] })).unwrap(),
        &kicad_10_0_8(),
    );
    assert_eq!(missing.status, PlanStatus::Conflict);
    assert!(
        missing
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "reference_not_found")
    );

    items.push(plan_item("SW1", Some("Test:Socket"), "kiid-duplicate"));
    let duplicate = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &parse_filters(&serde_json::json!({ "references": ["SW1"] })).unwrap(),
        &kicad_10_0_8(),
    );
    assert_eq!(duplicate.status, PlanStatus::Conflict);
    assert!(
        duplicate
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "duplicate_reference")
    );
    assert!(duplicate.prepared_items.is_empty());
}

#[test]
fn explicitly_selected_unlinked_footprint_is_a_conflict() {
    let (_temp, board, items) = plan_fixture();
    let plan = plan_updates(
        &board,
        &items,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &parse_filters(&serde_json::json!({ "references": ["TP1"] })).unwrap(),
        &kicad_10_0_8(),
    );

    assert_eq!(plan.status, PlanStatus::Conflict);
    assert!(
        plan.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "unlinked_footprint")
    );
    assert!(plan.prepared_items.is_empty());
}

#[test]
fn planner_returns_noop_after_the_prepared_update_is_applied() {
    let (_temp, board, items) = plan_fixture();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let first = plan_updates(
        &board,
        &[items[2].clone()],
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );
    assert_eq!(first.status, PlanStatus::Ready);

    let second = plan_updates(
        &board,
        &first.prepared_items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );

    assert_eq!(second.status, PlanStatus::Noop);
    assert_eq!(second.coverage.selected.planned, 1);
    assert_eq!(second.coverage.changed.planned, 0);
    assert_eq!(second.coverage.unchanged.planned, 1);
    assert!(second.prepared_items.is_empty());
}

/// A library change to the Datasheet alone is `metadata` with a content
/// reset, and nothing without one.
#[test]
fn datasheet_only_library_change_is_reported_as_metadata() {
    let base = parse_library_footprint("Test:Socket", LIBRARY_FOOTPRINT).unwrap();
    let current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let routed = BTreeSet::new();
    let applied =
        build_updated_instance(&current, &base, two_layers(), &net_codes, &routed, CONTENT)
            .unwrap();
    let applied =
        kiapi::board::types::FootprintInstance::decode(applied.item.value.as_slice()).unwrap();
    let changed_source =
        LIBRARY_FOOTPRINT.replace("new-datasheet.pdf", "replacement-datasheet.pdf");
    let changed = parse_library_footprint("Test:Socket", &changed_source).unwrap();

    for (resets, domains) in [
        (CONTENT, BTreeSet::from([ChangedDomain::Metadata])),
        (Resets::default(), BTreeSet::new()),
    ] {
        let prepared = build_updated_instance(
            &applied,
            &changed,
            two_layers(),
            &net_codes,
            &routed,
            resets,
        )
        .unwrap();
        assert_eq!(prepared.changed_domains, domains, "{resets:?}");
    }
}

#[test]
fn plan_revision_tracks_selected_board_library_and_filter_inputs_only() {
    let (_temp, board, mut items) = plan_fixture();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let filters = parse_filters(&serde_json::json!({ "references": ["SW1"] })).unwrap();
    let first = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &filters,
        &kicad_10_0_8(),
    );
    let identical = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &filters,
        &kicad_10_0_8(),
    );
    assert_eq!(first.plan_revision, identical.plan_revision);

    items[0] = plan_item("SW2", Some("Test:Socket"), "unselected-changed");
    let unrelated = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &filters,
        &kicad_10_0_8(),
    );
    assert_eq!(first.plan_revision, unrelated.plan_revision);

    items[2] = plan_item("SW1", Some("Test:Socket"), "selected-changed");
    let board_changed = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &filters,
        &kicad_10_0_8(),
    );
    assert_ne!(first.plan_revision, board_changed.plan_revision);

    std::fs::write(
        board.parent().unwrap().join("Test.pretty/Socket.kicad_mod"),
        LIBRARY_FOOTPRINT.replace("updated description", "library changed"),
    )
    .unwrap();
    let library_changed = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &filters,
        &kicad_10_0_8(),
    );
    assert_ne!(board_changed.plan_revision, library_changed.plan_revision);

    let different_filter = plan_updates(
        &board,
        &items,
        two_layers(),
        &net_codes,
        &BTreeSet::new(),
        &parse_filters(&serde_json::json!({ "references": ["SW2"] })).unwrap(),
        &kicad_10_0_8(),
    );
    assert_ne!(
        library_changed.plan_revision,
        different_filter.plan_revision
    );

    // A back-side mirror depends on the copper count, so the revision does.
    let different_stack = plan_updates(
        &board,
        &items,
        CopperStack::new(4).unwrap(),
        &net_codes,
        &BTreeSet::new(),
        &filters,
        &kicad_10_0_8(),
    );
    assert_ne!(library_changed.plan_revision, different_stack.plan_revision);
}

#[test]
fn tool_schema_defaults_to_dry_run_and_requires_only_the_board() {
    let definition = tool::<crate::tools::Standalone>();

    assert_eq!(definition.name, "update_footprints_from_library");
    assert_eq!(
        definition.input_schema["required"],
        serde_json::json!(["board"])
    );
    assert_eq!(
        definition.input_schema["properties"]["dry_run"]["default"],
        true
    );
    assert_eq!(
        definition.input_schema["properties"]["references"]["items"]["type"],
        "string"
    );
    assert_eq!(
        definition.input_schema["properties"]["library_ids"]["items"]["type"],
        "string"
    );
}

const C_0603_LIBRARY: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
);

#[test]
fn angles_fold_into_one_turn() {
    assert_eq!(within_a_turn(-90.0), 270.0);
    assert_eq!(within_a_turn(450.0), 90.0);
    assert_eq!(within_a_turn(-1e-14), 0.0);
    assert_eq!(degrees_in_half_turn(-90.0), 90.0);
    assert_eq!(degrees_in_half_turn(180.0), 0.0);
    assert_eq!(degrees_in_half_turn(270.0), 90.0);
    assert_eq!(degrees_in_half_turn(-1e-14), 0.0);
}

/// A footprint that matches its library plans no change, whether KiCad
/// placed it or this tool refreshed it (#970).
#[test]
fn kicad_reported_stock_footprints_plan_no_change() {
    let library =
        parse_library_footprint("Capacitor_SMD:C_0603_1608Metric", C_0603_LIBRARY).unwrap();
    for (name, bytes) in C_0603_CAPTURES {
        let prepared = build_updated_instance(
            &kiapi::board::types::FootprintInstance::decode(bytes).unwrap(),
            &library,
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap();
        assert!(
            prepared.changed_domains.is_empty(),
            "{name} changed: {:?}",
            prepared.changed_domains
        );
    }
}

/// The library's four `(type solid)` strokes stay solid, and its text and
/// generator property keep upright, as KiCad saves them (#970).
#[test]
fn refresh_sends_the_library_stroke_style_and_upright_text() {
    let library =
        parse_library_footprint("Capacitor_SMD:C_0603_1608Metric", C_0603_LIBRARY).unwrap();
    let prepared = build_updated_instance(
        &c_0603_capture("loaded_front_180"),
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    let items = &updated.definition.as_ref().unwrap().items;

    let styles: Vec<_> = items
        .iter()
        .filter(|item| item.type_url.ends_with("BoardGraphicShape"))
        .map(|item| {
            let shape = kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                .unwrap()
                .shape
                .unwrap();
            shape.attributes.unwrap().stroke.unwrap().style()
        })
        .collect();
    assert_eq!(styles, [kiapi::common::types::StrokeLineStyle::SlsSolid; 4]);

    let mut texts: Vec<_> = items
        .iter()
        .filter_map(|item| {
            if item.type_url.ends_with("BoardText") {
                kiapi::board::types::BoardText::decode(item.value.as_slice()).ok()
            } else if item.type_url.ends_with("Field") {
                kiapi::board::types::Field::decode(item.value.as_slice())
                    .ok()
                    .and_then(|field| field.text)
            } else {
                None
            }
        })
        .map(|text| {
            let text = text.text.unwrap();
            let attributes = text.attributes.unwrap();
            (text.text, attributes.keep_upright, attributes.multiline)
        })
        .collect();
    texts.sort();
    assert_eq!(
        texts,
        [
            ("${REFERENCE}".to_string(), true, true),
            ("SMD_2terminal_chip_molded".to_string(), true, true),
        ]
    );
}

/// Through the served dispatch, KiCad's own report of an unchanged stock
/// footprint dry-runs to `noop` (#970).
#[tokio::test]
async fn served_dry_run_of_an_unchanged_stock_footprint_is_noop() {
    let (_temp, board) = library_project("Capacitor_SMD", "C_0603_1608Metric", C_0603_LIBRARY);
    let footprint = builders::pack_any(
        &c_0603_capture("loaded_back_90"),
        "kiapi.board.types.FootprintInstance",
    );
    let mock = spawn_planner_mock(&board, footprint, false);
    let handler = crate::test_handler(crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: mock.kicad.address().to_string(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .unwrap();

    let response = handler
        .handle_message(serde_json::json!({
            "jsonrpc": "2.0", "id": 970, "method": "tools/call",
            "params": {
                "name": "update_footprints_from_library",
                "arguments": { "board": board.to_string_lossy() }
            }
        }))
        .await
        .unwrap();
    let result: crate::mcp::protocol::CallToolResult =
        serde_json::from_value(response.result.unwrap()).unwrap();
    let body = result_json(&result);
    assert_eq!(body["status"], "noop", "{body}");
    assert_eq!(body["coverage"]["unchanged"]["planned"], 1, "{body}");
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
}

/// One footprint whose library entry has gone is skipped, and the others are
/// refreshed, as KiCad's Update Footprints from Library does (#1164); one the
/// caller names is skipped the same way.
#[test]
fn a_footprint_whose_library_entry_is_gone_is_skipped_and_the_rest_planned() {
    let (_temp, board, _) = plan_fixture();
    let items = [
        plan_item("SW1", Some("Test:Socket"), "kiid-1"),
        plan_item("SW2", Some("Test:Gone"), "kiid-2"),
    ];
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let plan_with = |filters: &UpdateFilters| {
        plan_updates(
            &board,
            &items,
            two_layers(),
            &net_codes,
            &BTreeSet::new(),
            filters,
            &kicad_10_0_8(),
        )
    };

    let plan = plan_with(&UpdateFilters::default());
    assert_eq!(plan.status, PlanStatus::Ready, "{:?}", plan.diagnostics);
    assert!(plan.diagnostics.is_empty(), "{:?}", plan.diagnostics);
    assert_eq!(
        plan.changes
            .iter()
            .map(|change| change.reference.as_str())
            .collect::<Vec<_>>(),
        ["SW1"]
    );
    assert_eq!(plan.prepared_items.len(), 1);
    assert_eq!(plan.coverage.selected.planned, 2);
    assert_eq!(plan.coverage.changed.planned, 1);
    assert_eq!(plan.coverage.skipped_footprint.planned, 1);
    assert_eq!(plan.coverage.conflicts.planned, 0);
    assert_eq!(plan.skipped_footprints.len(), 1);
    let skipped = &plan.skipped_footprints[0];
    assert_eq!(skipped.code, "footprint_library_resolution_failed");
    assert_eq!(skipped.reference.as_deref(), Some("SW2"));
    assert!(skipped.message.contains("Gone"), "{}", skipped.message);

    let named = plan_with(&parse_filters(&serde_json::json!({ "references": ["SW2"] })).unwrap());
    assert_eq!(named.status, PlanStatus::Noop);
    assert!(named.diagnostics.is_empty() && named.changes.is_empty());
    assert_eq!(named.skipped_footprints.len(), 1);
    assert_eq!(
        named.skipped_footprints[0].reference.as_deref(),
        Some("SW2")
    );

    let body = result_json(&plan_response(&plan, Reply::Preview, &board));
    assert_eq!(body["status"], "ready", "{body}");
    assert_eq!(body["outcome"]["status"], "complete", "{body}");

    // An apply that left SW2 out is partial, as `update_pcb_from_schematic`
    // reports its skipped parts; one that had only SW2 to refresh did nothing.
    let mut applied = plan_with(&UpdateFilters::default());
    applied.coverage.changed.applied = 1;
    let reply = result_json(&plan_response(&applied, Reply::Applied, &board));
    assert_eq!(reply["status"], "applied", "{reply}");
    assert_eq!(reply["outcome"]["status"], "partial", "{reply}");
    assert_eq!(reply["outcome"]["requested"], 2, "{reply}");
    assert_eq!(reply["outcome"]["completed"], 1, "{reply}");
    assert_eq!(reply["outcome"]["failed"], 1, "{reply}");
    let reply = result_json(&plan_response(&named, Reply::NothingToApply, &board));
    assert_eq!(reply["status"], "noop", "{reply}");
    assert_eq!(reply["outcome"]["status"], "failed", "{reply}");
    assert_eq!(reply["outcome"]["completed"], 0, "{reply}");
    let reply = result_json(&plan_response(&named, Reply::Preview, &board));
    assert_eq!(reply["outcome"]["status"], "complete", "{reply}");
    assert_eq!(
        body["coverage"]["skipped_footprint"]["planned"], 1,
        "{body}"
    );
    assert_eq!(body["skipped_footprints"][0]["reference"], "SW2", "{body}");
    assert_eq!(
        body["skipped_footprints"][0]["code"],
        "footprint_library_resolution_failed"
    );
}

/// A skipped footprint is part of the plan revision, so an apply reviewed
/// with one skip does not run on a board where another footprint is skipped.
#[test]
fn a_skipped_footprint_is_part_of_the_plan_revision() {
    let (_temp, board, _) = plan_fixture();
    let revision = |missing: &str| {
        plan_updates(
            &board,
            &[
                plan_item("SW1", Some("Test:Socket"), "kiid-1"),
                plan_item("SW2", Some(missing), "kiid-2"),
            ],
            two_layers(),
            &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
            &BTreeSet::new(),
            &UpdateFilters::default(),
            &kicad_10_0_8(),
        )
        .plan_revision
    };
    assert_eq!(revision("Test:Gone"), revision("Test:Gone"));
    assert_ne!(revision("Test:Gone"), revision("Test:Missing"));
}

/// #1164: a library id with an empty part (KiCad's API sends the nickname
/// and the entry apart, joined here with `:`) and a library file that cannot
/// be read are skipped with their own codes, and the rest is still planned.
#[test]
fn a_malformed_id_and_an_unreadable_library_file_are_skipped() {
    let (_temp, board, _) = plan_fixture();
    // Not UTF-8, so reading it as text fails.
    std::fs::write(
        board
            .parent()
            .unwrap()
            .join("Test.pretty/Garbled.kicad_mod"),
        [0xff, 0xfe, 0x28],
    )
    .unwrap();
    let items = [
        plan_item("SW1", Some("Test:Socket"), "kiid-1"),
        plan_item("SW2", Some(":Socket"), "kiid-2"),
        plan_item("SW3", Some("Test:"), "kiid-3"),
        plan_item("SW4", Some("Test:Garbled"), "kiid-4"),
    ];
    let plan = plan_updates(
        &board,
        &items,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );
    assert_eq!(plan.status, PlanStatus::Ready, "{:?}", plan.diagnostics);
    assert_eq!(
        plan.changes
            .iter()
            .map(|change| change.reference.as_str())
            .collect::<Vec<_>>(),
        ["SW1"]
    );
    let skipped: Vec<(Option<&str>, &str)> = plan
        .skipped_footprints
        .iter()
        .map(|skip| (skip.reference.as_deref(), skip.code.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [
            (Some("SW2"), "invalid_library_id"),
            (Some("SW3"), "invalid_library_id"),
            (Some("SW4"), "footprint_library_read_failed"),
        ]
    );
    assert_eq!(plan.coverage.skipped_footprint.planned, 3);
}
