use super::*;

const NATIVE_CHILDREN: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/footprint_children_kicad10.kicad_pcb"
);

const GROUPED_U1: &str = "c7901245-d0c4-476f-8215-85f1183d04de";

const UNGROUPED_R1: &str = "20a44d6b-d6bb-4ec1-ac0c-f1d3d7e20db2";

#[test]
fn owned_groups_skip_owners_and_refuse_unknown_footprints() {
    let (_temp, board, _) = plan_fixture();
    let plan = plan_updates(
        &board,
        &[
            plan_item("U1", Some("Test:Socket"), GROUPED_U1),
            plan_item("R1", Some("Test:Socket"), UNGROUPED_R1),
            plan_item("X1", Some("Test:Socket"), "absent"),
        ],
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );
    assert_eq!(plan.changes.len(), 3);
    // R1 is only a member of a board-level group, which is not ownership.
    let found = owned_groups(NATIVE_CHILDREN, &plan.changes);
    let references = |found: &[UpdateDiagnostic]| {
        found
            .iter()
            .map(|finding| finding.reference.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(references(&found.owners), [Some("U1".to_string())]);
    assert!(
        found.owners[0].message.contains("owns 1 group,"),
        "{found:?}"
    );
    assert_eq!(references(&found.unknown), [Some("X1".to_string())]);
    let unreadable = owned_groups("(kicad_pcb", &plan.changes);
    assert!(unreadable.owners.is_empty());
    assert_eq!(unreadable.unknown.len(), 1);
}

/// An owner is skipped and the rest stays planned (#1164); the skip changes
/// the revision, and another footprint skipped instead gives another one. A
/// footprint whose groups can't be read refuses the plan.
#[test]
fn an_owned_group_skips_its_footprint_and_an_unknown_one_refuses_the_plan() {
    let (_temp, board, _) = plan_fixture();
    let planned = || {
        plan_updates(
            &board,
            &[
                plan_item("U1", Some("Test:Socket"), GROUPED_U1),
                plan_item("R1", Some("Test:Socket"), UNGROUPED_R1),
                plan_item("X1", Some("Test:Socket"), "absent"),
            ],
            two_layers(),
            &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
            &BTreeSet::new(),
            &UpdateFilters::default(),
            &kicad_10_0_8(),
        )
    };
    let mut plan = planned();
    let revision = plan.plan_revision.clone();
    // Each change's item, to check that U1's goes with U1.
    let items: Vec<_> = plan
        .changes
        .iter()
        .zip(&plan.prepared_items)
        .filter(|(change, _)| change.reference != "U1")
        .map(|(_, item)| item.clone())
        .collect();
    let mut groups = owned_groups(NATIVE_CHILDREN, &plan.changes);
    groups.unknown.clear();
    apply_owned_groups(&mut plan, groups);
    assert_eq!(plan.status, PlanStatus::Ready);
    assert_eq!(
        plan.changes
            .iter()
            .map(|change| change.reference.as_str())
            .collect::<Vec<_>>(),
        ["R1", "X1"]
    );
    // R1's and X1's items stay, in step with their changes.
    assert_eq!(plan.prepared_items, items);
    assert_eq!(plan.coverage.changed.planned, 2);
    assert_eq!(plan.coverage.skipped_footprint.planned, 1);
    assert_eq!(plan.skipped_footprints.len(), 1);
    assert_eq!(plan.skipped_footprints[0].reference.as_deref(), Some("U1"));
    assert_eq!(
        plan.skipped_footprints[0].code,
        "footprint_children_not_carried"
    );
    assert_ne!(plan.plan_revision, revision);

    // An apply that skips another footprint than its dry run did is stale.
    let skipped_u1 = plan.plan_revision.clone();
    let mut plan = planned();
    apply_owned_groups(
        &mut plan,
        OwnedGroups {
            owners: vec![UpdateDiagnostic {
                code: "footprint_children_not_carried".to_string(),
                message: "R1 owns 1 group".to_string(),
                reference: Some("R1".to_string()),
            }],
            unknown: Vec::new(),
        },
    );
    assert_eq!(plan.skipped_footprints.len(), 1);
    assert_ne!(plan.plan_revision, skipped_u1);

    let mut plan = planned();
    let groups = owned_groups(NATIVE_CHILDREN, &plan.changes);
    apply_owned_groups(&mut plan, groups);
    assert_eq!(plan.status, PlanStatus::Conflict);
    assert!(plan.changes.is_empty() && plan.prepared_items.is_empty());
    assert_eq!(plan.diagnostics.len(), 1);
    assert_eq!(plan.diagnostics[0].reference.as_deref(), Some("X1"));
    assert_eq!(plan.skipped_footprints.len(), 1);
}

#[tokio::test]
async fn refresh_skips_owned_groups_at_preview_and_rechecks_them_at_apply() {
    let (_temp, board, _) = plan_fixture();
    std::fs::write(&board, NATIVE_CHILDREN).unwrap();
    let mock = spawn_planner_mock(
        &board,
        plan_item("U1", Some("Test:Socket"), GROUPED_U1),
        false,
    );
    let handler = served(mock.kicad.address()).await;
    // U1 without its group.
    let group = "\t\t(group \"\"\n\t\t\t(uuid \"6b3f8f1e-e891-48a2-9dca-37c4a0d6ab82\")\n\t\t\t(members \"0b59daea-b25c-466e-a3c2-be0447f3dad9\" \"965d8d26-073b-410e-a23d-59d91417ce56\")\n\t\t)\n";
    assert_eq!(NATIVE_CHILDREN.matches(group).count(), 1);
    *mock.native_board.lock().unwrap() = NATIVE_CHILDREN.replacen(group, "", 1);
    let planned = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(planned["status"], "ready", "{planned}");
    assert_eq!(planned["outcome"]["status"], "complete");
    assert_eq!(planned["coverage"]["changed"]["applied"], 0);

    *mock.native_board.lock().unwrap() = NATIVE_CHILDREN.to_string();
    let preview = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(preview["status"], "noop", "{preview}");
    assert_eq!(
        preview["skipped_footprints"][0]["code"],
        "footprint_children_not_carried"
    );
    assert_eq!(preview["skipped_footprints"][0]["reference"], "U1");
    assert_eq!(preview["coverage"]["skipped_footprint"]["planned"], 1);
    assert_ne!(preview["plan_revision"], planned["plan_revision"]);

    // An apply of that preview has nothing to send: it is a noop that
    // refreshed nothing, so its outcome is not complete.
    let nothing = result_json(
        &served_call(
            &handler,
            json!({
                "board": board,
                "dry_run": false,
                "expected_plan_revision": preview["plan_revision"],
            }),
        )
        .await,
    );
    assert_eq!(nothing["status"], "noop", "{nothing}");
    assert_eq!(nothing["outcome"]["status"], "failed", "{nothing}");
    assert_eq!(nothing["skipped_footprints"][0]["reference"], "U1");
    let applied = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": planned["plan_revision"],
        }),
    )
    .await;
    assert!(
        !applied.is_error,
        "preserve the existing plan-conflict result"
    );
    let body = result_json(&applied);
    assert_eq!(body["status"], "conflict", "{body}");
    assert_eq!(body["diagnostics"][0]["code"], "stale_plan_revision");
    assert_eq!(
        body["skipped_footprints"][0]["code"],
        "footprint_children_not_carried"
    );
    assert_eq!(body["outcome"]["status"], "failed");
    assert_eq!(body["outcome"]["target"], board.display().to_string());
    assert_eq!(body["outcome"]["source"], "live_editor");
    assert_eq!(body["outcome"]["completed"], 0);
    assert_eq!(body["outcome"]["retry"]["scope"], "whole_request");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), NATIVE_CHILDREN);

    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
    assert!(capture.commit_actions.is_empty());
}

#[tokio::test]
async fn refresh_returns_a_failed_board_read_as_an_error() {
    let (_temp, board, _) = plan_fixture();
    let mock = spawn_planner_mock(
        &board,
        plan_item("U1", Some("Test:Socket"), GROUPED_U1),
        false,
    );
    // The IPC client refuses an empty snapshot as a failed read.
    *mock.native_board.lock().unwrap() = String::new();
    let before = std::fs::read(&board).unwrap();
    let handler = served(mock.kicad.address()).await;
    let body = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(body["status"], "conflict", "{body}");
    assert_eq!(
        body["diagnostics"][0]["code"], "preflight_conflict",
        "{body}"
    );
    assert!(
        body["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("empty PCB snapshot")
    );
    assert_eq!(body["outcome"]["status"], "failed");
    assert_eq!(body["outcome"]["source"], "live_editor");
    assert_eq!(body["outcome"]["completed"], 0);
    assert_eq!(std::fs::read(&board).unwrap(), before);
    assert_eq!(mock.capture.lock().unwrap().begin_count, 0);
}

#[tokio::test]
async fn dry_run_and_stale_revision_never_open_a_commit_or_send_updates() {
    let (_temp, board, items) = plan_fixture();
    let mock = spawn_planner_mock(&board, items[2].clone(), false);
    let context = test_context(mock.kicad.address());

    let dry_run =
        handle_update_footprints_from_library(&serde_json::json!({ "board": board }), &context)
            .await
            .unwrap();
    assert_eq!(result_json(&dry_run)["status"], "ready");

    let stale = handle_update_footprints_from_library(
        &serde_json::json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": "stale"
        }),
        &context,
    )
    .await
    .unwrap();
    let stale = result_json(&stale);
    assert_eq!(stale["status"], "conflict");
    assert_eq!(stale["diagnostics"][0]["code"], "stale_plan_revision");

    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
    assert!(capture.commit_actions.is_empty());
}

#[tokio::test]
async fn refresh_refuses_missing_front_pad_layers_before_any_write() {
    assert_front_layer_conflict_without_writes(
        &INNER_PAD_R0402.replace("(layer \"In2.Cu\")", "(layer \"F.SilkS\")"),
    )
    .await;
}

#[tokio::test]
async fn refresh_refuses_missing_front_graphic_layers_before_any_write() {
    assert_front_layer_conflict_without_writes(
        &INNER_PAD_R0402.replace("(layers \"In2.Cu\")", "(layers \"F.Cu\")"),
    )
    .await;
}

#[tokio::test]
async fn refresh_refuses_missing_front_property_layers_before_any_write() {
    let source = KICAD_LIBRARY_FOOTPRINT.replace(
        "(at 0.5 0.75 15)\n\t\t(layer \"F.Fab\")\n\t\t(hide yes)",
        "(at 0.5 0.75 15)\n\t\t(layer \"In2.Cu\")",
    );
    assert_front_layer_conflict_without_writes(&source).await;
}

#[tokio::test]
async fn refresh_refuses_missing_front_reference_point_layers_before_any_write() {
    let source = ISSUE_283_DIP8.replace(
        "\t\t(layer \"F.Fab\")\n\t)\n\t(embedded_fonts",
        "\t\t(layer \"In2.Cu\")\n\t)\n\t(embedded_fonts",
    );
    assert_front_layer_conflict_without_writes(&source).await;
}

async fn assert_front_layer_conflict_without_writes(source: &str) {
    let (temp, board) = libraries_project(&[
        ("Test", "Socket", KICAD_LIBRARY_FOOTPRINT),
        ("Other", "Socket", KICAD_LIBRARY_FOOTPRINT),
    ]);
    let mock = spawn_planner_mock_keeping(
        &board,
        vec![
            plan_item("SW1", Some("Test:Socket"), "kiid-1"),
            plan_item("SW2", Some("Other:Socket"), "kiid-2"),
        ],
        false,
        true,
    );
    let handler = served(mock.kicad.address()).await;
    let ready = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(ready["status"], "ready", "{ready}");
    assert_eq!(ready["coverage"]["changed"]["planned"], 2);

    std::fs::write(temp.path().join("Other.pretty/Socket.kicad_mod"), source).unwrap();
    for args in [
        json!({ "board": board }),
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": ready["plan_revision"],
        }),
    ] {
        let result = served_call(&handler, args).await;
        assert!(!result.is_error, "{result:?}");
        let body = result_json(&result);
        assert_eq!(body["status"], "conflict", "{body}");
        assert_eq!(body["coverage"]["changed"]["planned"], 0);
        assert_eq!(body["coverage"]["changed"]["applied"], 0);
        assert_eq!(
            body["diagnostics"],
            json!([{
                "code": "footprint_update_conflict",
                "message": "layer 'In2.Cu' is not on this 2-copper-layer board",
                "reference": "SW2",
            }])
        );
    }

    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
    assert!(capture.commit_actions.is_empty());
}
