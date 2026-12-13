use super::*;

const NATIVE_CHILDREN: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/footprint_children_kicad10.kicad_pcb"
);

const GROUPED_U1: &str = "c7901245-d0c4-476f-8215-85f1183d04de";

const UNGROUPED_R1: &str = "20a44d6b-d6bb-4ec1-ac0c-f1d3d7e20db2";

#[test]
fn owned_group_conflicts_name_only_footprints_that_own_a_group() {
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
    let found = owned_group_conflicts(NATIVE_CHILDREN, &plan.changes);
    assert_eq!(
        found
            .iter()
            .map(|conflict| conflict.reference.as_deref())
            .collect::<Vec<_>>(),
        [Some("U1"), Some("X1")]
    );
    assert!(found[0].message.contains("owns 1 group"), "{found:?}");
    assert_eq!(owned_group_conflicts("(kicad_pcb", &plan.changes).len(), 1);
}

#[tokio::test]
async fn refresh_refuses_owned_groups_at_preview_and_rechecks_them_at_apply() {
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
    assert_eq!(preview["status"], "conflict", "{preview}");
    assert_eq!(
        preview["diagnostics"][0]["code"],
        "footprint_children_not_carried"
    );
    assert_eq!(preview["diagnostics"][0]["reference"], "U1");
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
    assert_eq!(
        body["diagnostics"][0]["code"],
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
    assert!(body["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("empty PCB snapshot"));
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
