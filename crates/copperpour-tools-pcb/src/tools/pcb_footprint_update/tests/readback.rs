use super::*;

const ISSUE_85_NET_TIE_2_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/net_tie_2_smd_pad0.5mm_kicad10.kicad_mod"
);

const ISSUE_85_LED_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_led_d5.0mm_kicad10.kicad_mod"
);

const ISSUE_85_SFH2201_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_kicad10.kicad_mod"
);

const ISSUE_85_C_0603_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
);

const ISSUE_85_BEFORE_NT1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_before_NT1.ipc.bin"
);

const ISSUE_85_AFTER_NT1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_after_NT1.ipc.bin"
);

const ISSUE_85_BEFORE_D1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_before_D1.ipc.bin"
);

const ISSUE_85_AFTER_D1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_after_D1.ipc.bin"
);

const ISSUE_85_BEFORE_Q1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_before_Q1.ipc.bin"
);

const ISSUE_85_AFTER_Q1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_after_Q1.ipc.bin"
);

const ISSUE_85_BEFORE_C1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_before_C1.ipc.bin"
);

const ISSUE_85_AFTER_C1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_parent_after_C1.ipc.bin"
);

fn issue_85_project() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("parent_check.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20241229))\n").unwrap();
    for (lib, name, source) in [
        ("NetTie", "NetTie-2_SMD_Pad0.5mm", ISSUE_85_NET_TIE_2_MOD),
        ("LED_THT", "LED_D5.0mm", ISSUE_85_LED_MOD),
        ("OptoDevice", "Osram_SFH2201", ISSUE_85_SFH2201_MOD),
        ("Capacitor_SMD", "C_0603_1608Metric", ISSUE_85_C_0603_MOD),
    ] {
        let pretty = temp.path().join(format!("{lib}.pretty"));
        std::fs::create_dir_all(&pretty).unwrap();
        std::fs::write(pretty.join(format!("{name}.kicad_mod")), source).unwrap();
    }
    std::fs::write(
            temp.path().join("fp-lib-table"),
            "(fp_lib_table\n\
             (lib (name \"NetTie\")(type \"KiCad\")(uri \"${KIPRJMOD}/NetTie.pretty\"))\n\
             (lib (name \"LED_THT\")(type \"KiCad\")(uri \"${KIPRJMOD}/LED_THT.pretty\"))\n\
             (lib (name \"OptoDevice\")(type \"KiCad\")(uri \"${KIPRJMOD}/OptoDevice.pretty\"))\n\
             (lib (name \"Capacitor_SMD\")(type \"KiCad\")(uri \"${KIPRJMOD}/Capacitor_SMD.pretty\"))\n\
             )\n",
        )
        .unwrap();
    (temp, board)
}

/// Real KiCad 10.0.8 captures (#85 part B): before and after a live
/// parent-footprint update, KiCad preserves `FootprintInstance.id` and
/// `FootprintInstance.parent` (the board's KIID), regenerates `parent` on
/// every rebuilt child (pads, custom pad shapes, graphics, user text,
/// reference points, library custom fields), leaves untouched footprints
/// byte-for-byte identical, and converges to `noop` on the next dry run.
#[test]
fn kicad_10_0_8_captures_regenerate_child_parents_and_converge_to_noop() {
    assert_eq!(
        ISSUE_85_BEFORE_C1, ISSUE_85_AFTER_C1,
        "unselected footprint C1 must be byte-for-byte unchanged"
    );
    let (_temp, board) = issue_85_project();
    let net_codes = BTreeMap::from([("GND".to_string(), 1), ("AGND".to_string(), 2)]);
    let kicad = kicad_10_0_8();

    for (label, before_bytes, after_bytes) in [
        ("NT1", ISSUE_85_BEFORE_NT1, ISSUE_85_AFTER_NT1),
        ("D1", ISSUE_85_BEFORE_D1, ISSUE_85_AFTER_D1),
        ("Q1", ISSUE_85_BEFORE_Q1, ISSUE_85_AFTER_Q1),
    ] {
        let before = decode_captured_footprint(before_bytes);
        let after = decode_captured_footprint(after_bytes);
        let fp_id = before.id.as_ref().unwrap().value.as_str();
        assert_eq!(after.id, before.id, "{label} kept its KIID");
        assert!(
            before.parent.is_some(),
            "{label} carries the board KIID as FootprintInstance.parent"
        );
        assert_eq!(
            after.parent, before.parent,
            "{label} preserved FootprintInstance.parent"
        );
        assert!(
            child_parent_mismatches(&before, fp_id, true).is_empty(),
            "{label} before capture has every child parented to {fp_id}"
        );
        assert!(
            child_parent_mismatches(&after, fp_id, true).is_empty(),
            "{label} after capture has every child regenerated with parent {fp_id}"
        );

        // Request payload sent to UpdateItems keeps FootprintInstance.id/parent
        // and leaves newly built children with parent: None (never tries to
        // reparent by writing read-only child parent fields).
        let before_any = builders::pack_any(&before, "kiapi.board.types.FootprintInstance");
        let plan = plan_updates(
            &board,
            &[before_any],
            CopperStack::new(2).unwrap(),
            &net_codes,
            &BTreeSet::new(),
            &UpdateFilters::default(),
            &kicad,
        );
        assert_eq!(plan.status, PlanStatus::Ready, "{label} before plans Ready");
        let request = decode_captured_footprint(&plan.prepared_items[0].value);
        assert_eq!(request.id, before.id, "{label} request targets exact KIID");
        assert_eq!(
            request.parent, before.parent,
            "{label} request preserves FootprintInstance.parent"
        );
        let request_pads = decoded_pads(&request);
        assert!(
            !request_pads.is_empty() && request_pads.iter().all(|pad| pad.parent.is_none()),
            "{label} request leaves newly built pad parents as None"
        );

        // Post-commit readback against the real KiCad 10.0.8 after capture passes.
        let after_any = builders::pack_any(&after, "kiapi.board.types.FootprintInstance");
        let mut changes = plan.changes;
        assert!(
            verify_post_commit_readback(std::slice::from_ref(&after_any), &mut changes, true)
                .is_ok(),
            "{label} real KiCad after-capture passes post-commit readback verification"
        );

        // Second dry run against the real KiCad after capture converges to noop.
        let second_plan = plan_updates(
            &board,
            &[after_any],
            CopperStack::new(2).unwrap(),
            &net_codes,
            &BTreeSet::new(),
            &UpdateFilters::default(),
            &kicad,
        );
        assert_eq!(
            second_plan.status,
            PlanStatus::Noop,
            "{label} after capture converges to noop: {:?}",
            second_plan.changes
        );
    }
}

/// Served dispatch (#85 part B): updating only NT1 on a multi-footprint
/// board targets only NT1's KIID in `UpdateItems`, never touches D1 or C1,
/// and succeeds when readback returns KiCad's real regenerated child
/// parents (`issue_85_parent_after_NT1.ipc.bin`).
#[tokio::test]
async fn reliability_contract_refresh_serves_legacy_apply_fields_and_verified_outcome() {
    let (_temp, board) = issue_85_project();
    let before_items = vec![
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_BEFORE_NT1),
            "kiapi.board.types.FootprintInstance",
        ),
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_BEFORE_D1),
            "kiapi.board.types.FootprintInstance",
        ),
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_BEFORE_C1),
            "kiapi.board.types.FootprintInstance",
        ),
    ];
    let after_readback = vec![
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_AFTER_NT1),
            "kiapi.board.types.FootprintInstance",
        ),
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_BEFORE_D1),
            "kiapi.board.types.FootprintInstance",
        ),
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_BEFORE_C1),
            "kiapi.board.types.FootprintInstance",
        ),
    ];
    let nt1_kiid = decode_captured_footprint(ISSUE_85_BEFORE_NT1)
        .id
        .unwrap()
        .value;
    let mock = spawn_planner_mock_with_readback(
        &board,
        before_items,
        false,
        true,
        (10, 0, 8),
        false,
        Some(after_readback),
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(
        &served_call(
            &handler,
            serde_json::json!({
                "board": board,
                "references": ["NT1"],
            }),
        )
        .await,
    );
    assert_eq!(plan["status"], "ready", "{plan}");

    let applied = served_call(
        &handler,
        serde_json::json!({
            "board": board,
            "references": ["NT1"],
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(!applied.is_error, "{body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["plan_revision"], plan["plan_revision"]);
    assert_eq!(body["coverage"]["changed"]["applied"], 1);
    assert_eq!(body["changes"][0]["reference"], "NT1");
    assert_eq!(body["changes"][0]["preserved"]["kiid"], true);
    assert_eq!(body["changes"][0]["preserved"]["pad_nets"], true);
    assert_eq!(body["diagnostics"], json!([]));
    assert_eq!(
        body["undo"],
        "Ctrl-Z reverses the whole footprint library update."
    );
    assert_eq!(
        body["outcome"],
        json!({
            "status": "complete",
            "target": board,
            "source": "live_editor",
            "requested": 1,
            "completed": 1,
            "failed": 0,
            "retry": null
        })
    );

    let sent = &mock.capture.lock().unwrap().updated_items;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].len(), 1, "only NT1 was sent in UpdateItems");
    let sent_fp = decode_captured_footprint(&sent[0][0].value);
    assert_eq!(
        sent_fp.id.as_ref().map(|id| id.value.as_str()),
        Some(nt1_kiid.as_str()),
        "UpdateItems targeted NT1's exact KIID"
    );
}

/// #1164: an apply that skipped a footprint keeps the skip in its reply when
/// the commit's outcome is unknown, when KiCad refuses the commit, and when
/// the board cannot be read back after it, and counts it as requested and
/// not completed, as an applied reply does. Each case keeps its own error:
/// a refusal other than busy or not ready stays the plan conflict it is when
/// planning meets it (`board_gate.rs`), with no `error`.
#[tokio::test]
async fn an_uncertain_or_refused_apply_still_reports_its_skips() {
    use kiapi::common::ApiStatusCode::{AsBadRequest, AsBusy};
    for (fault, outcome, kind, reason) in [
        (
            FaultyReply::MissingPublishPayload,
            "uncertain",
            Some("ipc_outcome_unknown"),
            "no EndCommit response payload",
        ),
        (
            FaultyReply::RefusedUpdate(AsBusy),
            "failed",
            Some("plan_blocked"),
            "KiCad is busy (AS_BUSY), so the footprint library update was not applied",
        ),
        (
            FaultyReply::RefusedUpdate(AsBadRequest),
            "failed",
            None,
            "changes dropped: KiCad IPC error: the double refuses the command (AS_BAD_REQUEST)",
        ),
        (
            FaultyReply::RefusedReadback(AsBadRequest),
            "uncertain",
            Some("mutation_outcome_uncertain"),
            "the board could not be read back after the commit",
        ),
    ] {
        let (_temp, board, _) = plan_fixture();
        let mock = spawn_planner_mock_keeping(
            &board,
            vec![
                plan_item("SW1", Some("Test:Socket"), "socket-1"),
                plan_item("SW2", Some("Test:Gone"), "socket-2"),
            ],
            false,
            true,
        );
        let handler = served(mock.kicad.address()).await;
        let plan = result_json(&served_call(&handler, json!({"board": board})).await);
        assert_eq!(plan["status"], "ready", "{plan}");
        *mock.faulty_reply.lock().unwrap() = Some(fault);
        let applied = served_call(
            &handler,
            json!({
                "board": board,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
        )
        .await;
        let body = result_json(&applied);
        assert_eq!(applied.is_error, kind.is_some(), "{body}");
        match kind {
            Some(kind) => {
                assert_eq!(body["error"]["kind"], kind, "{body}");
                assert!(body["error"].to_string().contains(reason), "{body}");
            }
            None => {
                assert!(body.get("error").is_none(), "{body}");
                assert_eq!(body["status"], "conflict", "{body}");
                assert_eq!(
                    body["diagnostics"][0]["code"], "preflight_conflict",
                    "{body}"
                );
                let message = body["diagnostics"][0]["message"].as_str().unwrap();
                assert!(message.ends_with(reason), "{message}");
            }
        }
        assert_eq!(body["skipped_footprints"][0]["reference"], "SW2", "{body}");
        assert_eq!(
            body["skipped_footprints"][0]["code"], "footprint_library_resolution_failed",
            "{body}"
        );
        assert_eq!(
            body["coverage"]["skipped_footprint"]["planned"], 1,
            "{body}"
        );
        // The plan's counts, with nothing applied: SW1 was to change.
        assert_eq!(plan["coverage"]["changed"]["planned"], 1, "{plan}");
        for count in [
            "selected",
            "changed",
            "unchanged",
            "skipped_unlinked",
            "skipped_footprint",
        ] {
            assert_eq!(
                body["coverage"][count]["planned"], plan["coverage"][count]["planned"],
                "{count}: {body}"
            );
            assert_eq!(body["coverage"][count]["applied"], 0, "{count}: {body}");
        }
        // A refused commit keeps its refusal as the one conflict; an
        // uncertain one has the plan's, none.
        let conflicts = if outcome == "failed" { 1 } else { 0 };
        assert_eq!(
            body["coverage"]["conflicts"]["planned"], conflicts,
            "{body}"
        );
        // The same `coverage` keys as every other reply from a plan.
        let mut keys: Vec<&str> = body["coverage"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "atomicity",
                "changed",
                "conflicts",
                "selected",
                "skipped_footprint",
                "skipped_unlinked",
                "transport",
                "unchanged"
            ],
            "{body}"
        );
        assert_eq!(body["outcome"]["status"], outcome, "{body}");
        assert_eq!(body["outcome"]["requested"], 2, "{body}");
        assert_eq!(body["outcome"]["completed"], 0, "{body}");
        assert_eq!(body["outcome"]["failed"], 2, "{body}");
    }
}

#[tokio::test]
async fn reliability_contract_refresh_does_not_repeat_an_unacknowledged_commit() {
    assert_unconfirmed_publish(FaultyReply::MissingPublishPayload).await;
}

#[tokio::test]
async fn refresh_rejects_a_wrong_type_publish_reply_without_dropping() {
    assert_unconfirmed_publish(FaultyReply::WrongPublishPayload).await;
}

async fn assert_unconfirmed_publish(fault: FaultyReply) {
    let (_temp, board, _) = plan_fixture();
    let kiid = "socket-1";
    let mock = spawn_planner_mock(&board, plan_item("SW1", Some("Test:Socket"), kiid), false);
    *mock.faulty_reply.lock().unwrap() = Some(fault);
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, json!({"board": board})).await);
    assert_eq!(plan["status"], "ready");
    let applied = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"]
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(applied.is_error, "{body}");
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown");
    assert_eq!(body["recovery"]["mutation_outcome"], "unknown");
    assert_eq!(body["update_started"], true);
    assert_eq!(body["commit_acknowledged"], false);
    assert_eq!(body["plan_revision"], plan["plan_revision"]);
    assert_eq!(
        body["unverified_footprints"],
        json!([{"reference": "SW1", "kiid": kiid}])
    );
    assert_eq!(body["outcome"]["status"], "uncertain");
    assert_eq!(body["outcome"]["completed"], 0);
    // Nothing verified, so no change counts as applied.
    assert_eq!(body["coverage"]["changed"]["applied"], 0, "{body}");
    assert_eq!(body["outcome"]["retry"]["safe"], false);
    assert_eq!(body["outcome"]["retry"]["scope"], "inspect_target");

    // The test editor kept the edit. A fresh preview can discover that without writing again.
    let inspected = result_json(&served_call(&handler, json!({"board": board})).await);
    assert_eq!(inspected["status"], "noop", "{inspected}");
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 1);
    assert_eq!(capture.update_batches, vec![1]);
    assert_eq!(
        capture.commit_actions,
        [kiapi::common::commands::CommitAction::CmaCommit]
    );
}

#[tokio::test]
async fn staged_inventory_cannot_confirm_a_footprint_noop() {
    let (_temp, board) = issue_85_project();
    let mock = spawn_planner_mock(
        &board,
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_AFTER_NT1),
            "kiapi.board.types.FootprintInstance",
        ),
        false,
    );
    let handler = served(mock.kicad.address()).await;
    let reports = crate::test_support::RecordingCaptureSink::install(&handler);
    for pending in [false, true] {
        if pending {
            *mock.faulty_reply.lock().unwrap() = Some(FaultyReply::RefusedUpdateAndDrop(
                kiapi::common::ApiStatusCode::AsBusy,
            ));
            crate::tools::pcb_routing_items::tests::leave_busy_drop(&mock.kicad, &board);
        }
        for tool in [
            "update_footprints_from_library",
            "repair_corrupted_footprints",
        ] {
            let preview =
                crate::test_support::served_call(&handler, tool, json!({"board":board})).await;
            let plan = result_json(&preview);
            assert!(
                !preview.is_error && plan["status"] == "noop",
                "{tool}: {plan}"
            );
            let response = crate::test_support::served_call(
                &handler,
                tool,
                json!({
                    "board":board, "dry_run":false, "expected_plan_revision":plan["plan_revision"]
                }),
            )
            .await;
            let body = result_json(&response);
            if !pending {
                assert!(
                    !response.is_error && body["status"] == "noop",
                    "{tool}: {body}"
                );
                continue;
            }
            assert!(response.is_error, "{tool}: {body}");
            assert_eq!(
                body["error"]["kind"], "ipc_outcome_unknown",
                "{tool}: {body}"
            );
            assert!(body["message"].as_str().unwrap().contains("staged changes"));
            assert_eq!(body["recovery"]["retry_safe"], false);
            if tool == "update_footprints_from_library" {
                assert_eq!(body["plan_revision"], plan["plan_revision"]);
                assert_eq!(body["update_started"], false);
                assert_eq!(body["outcome"]["status"], "uncertain");
                assert_eq!(body["outcome"]["requested"], 1);
                assert_eq!(body["outcome"]["completed"], 0);
                assert_eq!(body["outcome"]["retry"]["safe"], false);
            }
        }
    }
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 1);
    assert_eq!(
        capture.commit_actions,
        [kiapi::common::commands::CommitAction::CmaDrop]
    );
    assert!(capture.update_batches.is_empty());
    assert!(reports.captured().is_empty());
}

#[tokio::test]
async fn refresh_refuses_missing_inventory_but_accepts_a_typed_empty_list() {
    let (_temp, board, _) = plan_fixture();
    let before = std::fs::read(&board).unwrap();
    let mock = spawn_planner_mock_keeping(&board, vec![], false, true);
    let handler = served(mock.kicad.address()).await;
    let args = json!({"board": board});
    let noop = result_json(&served_call(&handler, args.clone()).await);
    assert_eq!(noop["status"], "noop");
    assert_eq!(noop["outcome"]["status"], "complete");

    *mock.faulty_reply.lock().unwrap() = Some(FaultyReply::MissingInventory);
    let refusal = result_json(&served_call(&handler, args).await);
    assert_eq!(refusal["status"], "conflict");
    assert_eq!(refusal["outcome"]["status"], "failed");
    assert_eq!(refusal["outcome"]["source"], "live_editor");
    assert_eq!(refusal["outcome"]["completed"], 0);
    assert_eq!(std::fs::read(&board).unwrap(), before);
    assert_eq!(mock.capture.lock().unwrap().begin_count, 0);
}

#[tokio::test]
async fn refresh_refuses_each_invalid_inventory_before_its_reviewed_apply() {
    let (_temp, board) = issue_85_project();
    let before = std::fs::read(&board).unwrap();
    let mock = spawn_planner_mock(
        &board,
        builders::pack_any(
            &decode_captured_footprint(ISSUE_85_BEFORE_NT1),
            "kiapi.board.types.FootprintInstance",
        ),
        false,
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, json!({"board": board})).await);
    assert_eq!(plan["status"], "ready", "{plan}");
    let apply = json!({
        "board": board, "dry_run": false, "expected_plan_revision": plan["plan_revision"]
    });

    for (fault, reason) in [
        (
            FaultyReply::WrongInventoryReply,
            "unexpected GetItems response type",
        ),
        (
            FaultyReply::WrongInventoryItem,
            "unexpected footprint inventory item type",
        ),
        (
            FaultyReply::WrongInventoryBoard,
            "GetItems response names a different board",
        ),
        (
            FaultyReply::DuplicateInventoryId,
            "duplicate footprint KIID",
        ),
    ] {
        *mock.faulty_reply.lock().unwrap() = Some(fault);
        let refusal = result_json(&served_call(&handler, apply.clone()).await);
        assert_eq!(refusal["status"], "conflict", "{refusal}");
        assert_eq!(refusal["outcome"]["status"], "failed", "{refusal}");
        let message = refusal["diagnostics"][0]["message"].as_str().unwrap();
        assert!(message.contains(reason), "{refusal}");
    }
    assert_eq!(std::fs::read(&board).unwrap(), before);
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
    assert!(capture.commit_actions.is_empty());
}

#[tokio::test]
async fn refresh_reports_the_verified_footprint_and_the_graphics_change_not_kept() {
    let (_temp, board, _) = plan_fixture();
    let plan = plan_updates(
        &board,
        &[plan_item("SW1", Some("Test:Socket"), "socket-1")],
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );
    let mut placed =
        decode_captured_footprint(&populate_child_parents(&plan.prepared_items[0]).value);
    let verified = plan_item("SW2", Some("Test:Socket"), "socket-2");
    let verified_plan = plan_updates(
        &board,
        std::slice::from_ref(&verified),
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &UpdateFilters::default(),
        &kicad_10_0_8(),
    );
    let items = &mut placed.definition.as_mut().unwrap().items;
    let graphic = items
        .iter()
        .position(|item| item.type_url.ends_with("BoardGraphicShape"))
        .unwrap();
    items.remove(graphic);

    let dropped = builders::pack_any(&placed, "kiapi.board.types.FootprintInstance");
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![dropped.clone(), verified],
        false,
        true,
        (10, 0, 8),
        false,
        Some(vec![
            dropped,
            populate_child_parents(&verified_plan.prepared_items[0]),
        ]),
    );
    let handler = served(mock.kicad.address()).await;
    let preview = result_json(&served_call(&handler, json!({"board": board})).await);
    assert_eq!(preview["status"], "ready");
    assert_eq!(
        preview["changes"][0]["changed_domains"],
        json!(["graphics"])
    );
    let result = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": preview["plan_revision"]
        }),
    )
    .await;
    let body = result_json(&result);
    assert!(result.is_error, "{body}");
    assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("Graphics")
    );
    assert_eq!(body["commit_acknowledged"], true);
    assert_eq!(
        body["verified_footprints"],
        json!([{"reference": "SW2", "kiid": "socket-2"}])
    );
    assert_eq!(
        body["unverified_footprints"],
        json!([{"reference": "SW1", "kiid": "socket-1"}])
    );
    assert_eq!(body["outcome"]["retry"]["scope"], "inspect_target");
    assert_eq!(body["outcome"]["status"], "partial");
    assert_eq!(body["outcome"]["completed"], 1);
    assert_eq!(body["outcome"]["failed"], 1);
    // The coverage counts the verified footprint as applied, as the outcome does.
    assert_eq!(body["coverage"]["changed"]["planned"], 2, "{body}");
    assert_eq!(body["coverage"]["changed"]["applied"], 1, "{body}");
}

#[tokio::test]
async fn refresh_reads_reset_datasheet_from_the_placed_instance() {
    let (_temp, board, _) = plan_fixture();
    let initial = plan_item("SW1", Some("Test:Socket"), "socket-1");
    let filters = parse_filters(&json!({"reset_text_content": true})).unwrap();
    let plan = plan_updates(
        &board,
        std::slice::from_ref(&initial),
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        &filters,
        &kicad_10_0_8(),
    );
    let mut observed =
        decode_captured_footprint(&populate_child_parents(&plan.prepared_items[0]).value);
    assert_eq!(
        field_text(observed.datasheet_field.as_ref()),
        "new-datasheet.pdf"
    );
    // KiCad serializes the Datasheet and Description on the instance.
    let definition = observed.definition.as_mut().unwrap();
    definition.datasheet_field = None;
    definition.description_field = None;
    for keeps_datasheet in [true, false] {
        let mut readback = observed.clone();
        if !keeps_datasheet {
            apply_field_value(&mut readback.datasheet_field, Some("old-datasheet.pdf"));
        }
        let mock = spawn_planner_mock_with_readback(
            &board,
            vec![initial.clone()],
            false,
            true,
            (10, 0, 8),
            false,
            Some(vec![builders::pack_any(
                &readback,
                "kiapi.board.types.FootprintInstance",
            )]),
        );
        let handler = served(mock.kicad.address()).await;
        let request = json!({"board": board, "reset_text_content": true});
        let preview = result_json(&served_call(&handler, request.clone()).await);
        assert_eq!(preview["status"], "ready");
        let mut apply = request;
        apply["dry_run"] = json!(false);
        apply["expected_plan_revision"] = preview["plan_revision"].clone();
        let result = served_call(&handler, apply).await;
        let body = result_json(&result);
        if keeps_datasheet {
            assert!(!result.is_error, "{body}");
            assert_eq!(body["outcome"]["status"], "complete");
            let next = result_json(
                &served_call(
                    &handler,
                    json!({"board": board, "reset_text_content": true}),
                )
                .await,
            );
            assert_eq!(next["status"], "noop", "{next}");
        } else {
            assert!(result.is_error, "{body}");
            assert_eq!(body["outcome"]["status"], "uncertain");
        }
    }
}

#[tokio::test]
async fn refresh_distinguishes_an_unknown_begin_from_an_unconfirmed_drop() {
    use kiapi::common::commands::CommitAction::CmaDrop;

    for (fault, update_started) in [
        (FaultyReply::MissingBeginPayload, false),
        (FaultyReply::WrongBeginPayload, false),
        (FaultyReply::WrongDropPayload, true),
        // Not `plan_blocked`: KiCad may still hold the commit open (#1251).
        (
            FaultyReply::RefusedUpdateAndDrop(kiapi::common::ApiStatusCode::AsBusy),
            true,
        ),
    ] {
        let (_temp, board, _) = plan_fixture();
        let mock = spawn_planner_mock(
            &board,
            plan_item("SW1", Some("Test:Socket"), "socket-1"),
            true,
        );
        *mock.faulty_reply.lock().unwrap() = Some(fault);
        let handler = served(mock.kicad.address()).await;
        let plan = result_json(&served_call(&handler, json!({"board": board})).await);
        assert_eq!(plan["status"], "ready");
        let result = served_call(
            &handler,
            json!({
                "board": board,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
        )
        .await;
        let body = result_json(&result);
        assert!(result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown");
        assert_eq!(body["update_started"], update_started);
        assert_eq!(body["outcome"]["status"], "uncertain");
        assert_eq!(body["outcome"]["retry"]["scope"], "inspect_target");
        assert_eq!(
            body["unverified_footprints"].as_array().unwrap().len(),
            usize::from(update_started)
        );
        let capture = mock.capture.lock().unwrap();
        assert_eq!(capture.begin_count, 1);
        if update_started {
            assert_eq!(capture.update_batches, vec![1]);
            assert_eq!(capture.commit_actions, [CmaDrop]);
        } else {
            assert!(capture.update_batches.is_empty());
            assert!(capture.commit_actions.is_empty());
        }
    }
}

/// Served dispatch (#85 part B): echoing the request back (rebuilt
/// children still have `parent: None`) on KiCad 10.0.8 must NOT be treated
/// as observed parent evidence — apply returns `mutation_outcome_uncertain`.
#[tokio::test]
async fn served_apply_rejects_echoed_request_without_regenerated_child_parents() {
    let (_temp, board) = issue_85_project();
    let before_nt1 = builders::pack_any(
        &decode_captured_footprint(ISSUE_85_BEFORE_NT1),
        "kiapi.board.types.FootprintInstance",
    );
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![before_nt1],
        false,
        true,
        (10, 0, 8),
        false, // echo request verbatim (rebuilt pads/graphics have parent: None)
        None,
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(plan["status"], "ready", "{plan}");

    let applied = served_call(
        &handler,
        serde_json::json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(applied.is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("unexpected child parent KIIDs"),
        "{body}"
    );
}

/// Served dispatch (#85 part B): a board footprint with no KIID is refused
/// as `status: conflict` before any IPC write.
#[tokio::test]
async fn served_plan_refuses_footprint_without_kiid_before_writing() {
    let (_temp, board) = issue_85_project();
    let mut missing_id = decode_captured_footprint(ISSUE_85_BEFORE_NT1);
    missing_id.id = None;
    let mock = spawn_planner_mock(
        &board,
        builders::pack_any(&missing_id, "kiapi.board.types.FootprintInstance"),
        false,
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(plan["status"], "conflict", "{plan}");
    assert_eq!(
        plan["diagnostics"][0]["code"], "footprint_update_conflict",
        "{plan}"
    );
    assert!(
        plan["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("no KIID"),
        "{plan}"
    );
    assert!(mock.capture.lock().unwrap().update_batches.is_empty());
}

/// Post-commit readback rejects missing target KIID, changed footprint
/// parent KIID, wrong child parent KIID across every child kind, and lost
/// preserved state, while accepting `parent: None` on pre-10.0.6 KiCad.
#[test]
fn post_commit_readback_catches_parent_identity_and_preservation_mismatches() {
    let (_temp, board) = issue_85_project();
    let net_codes = BTreeMap::from([("GND".to_string(), 1), ("AGND".to_string(), 2)]);
    let kicad = kicad_10_0_8();

    let make_changes = |before_bytes: &[u8]| {
        let before = decode_captured_footprint(before_bytes);
        let plan = plan_updates(
            &board,
            &[builders::pack_any(
                &before,
                "kiapi.board.types.FootprintInstance",
            )],
            CopperStack::new(2).unwrap(),
            &net_codes,
            &BTreeSet::new(),
            &UpdateFilters::default(),
            &kicad,
        );
        assert_eq!(plan.status, PlanStatus::Ready);
        plan.changes
    };

    // 1. Target footprint KIID missing from readback.
    let mut changes = make_changes(ISSUE_85_BEFORE_NT1);
    let mut wrong_kiid = decode_captured_footprint(ISSUE_85_AFTER_NT1);
    wrong_kiid.id = Some(kiapi::common::types::Kiid {
        value: "00000000-0000-0000-0000-000000000000".to_string(),
    });
    let err = verify_post_commit_readback(
        &[builders::pack_any(
            &wrong_kiid,
            "kiapi.board.types.FootprintInstance",
        )],
        &mut changes,
        true,
    )
    .unwrap_err();
    assert!(
        err.contains("was not found in post-commit readback"),
        "{err}"
    );

    // 2. FootprintInstance.parent changed on readback.
    let mut changes = make_changes(ISSUE_85_BEFORE_NT1);
    let mut wrong_fp_parent = decode_captured_footprint(ISSUE_85_AFTER_NT1);
    wrong_fp_parent.parent = Some(kiapi::common::types::Kiid {
        value: "11111111-1111-1111-1111-111111111111".to_string(),
    });
    let err = verify_post_commit_readback(
        &[builders::pack_any(
            &wrong_fp_parent,
            "kiapi.board.types.FootprintInstance",
        )],
        &mut changes,
        true,
    )
    .unwrap_err();
    assert!(err.contains("changed its parent KIID"), "{err}");

    // 3. Wrong child parent KIID on D1's ReferencePoint (the last child kind).
    let mut changes = make_changes(ISSUE_85_BEFORE_D1);
    let mut wrong_rp_parent = decode_captured_footprint(ISSUE_85_AFTER_D1);
    for item in &mut wrong_rp_parent.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.ReferencePoint") {
            let mut rp =
                kiapi::board::types::ReferencePoint::decode(item.value.as_slice()).unwrap();
            rp.parent = Some(kiapi::common::types::Kiid {
                value: "22222222-2222-2222-2222-222222222222".to_string(),
            });
            *item = builders::pack_any(&rp, "kiapi.board.types.ReferencePoint");
        }
    }
    let err = verify_post_commit_readback(
        &[builders::pack_any(
            &wrong_rp_parent,
            "kiapi.board.types.FootprintInstance",
        )],
        &mut changes,
        false, // rejected even when KiCad < 10.0.6
    )
    .unwrap_err();
    assert!(err.contains("reference point parent is"), "{err}");

    // 4. Wrong child parent KIID on Q1's custom pad shape.
    let mut changes = make_changes(ISSUE_85_BEFORE_Q1);
    let mut wrong_custom_parent = decode_captured_footprint(ISSUE_85_AFTER_Q1);
    for item in &mut wrong_custom_parent.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            if let Some(shape) = pad
                .pad_stack
                .as_mut()
                .and_then(|s| s.copper_layers.first_mut())
                .and_then(|l| l.custom_shapes.first_mut())
            {
                shape.parent = Some(kiapi::common::types::Kiid {
                    value: "33333333-3333-3333-3333-333333333333".to_string(),
                });
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
                break;
            }
        }
    }
    let err = verify_post_commit_readback(
        &[builders::pack_any(
            &wrong_custom_parent,
            "kiapi.board.types.FootprintInstance",
        )],
        &mut changes,
        true,
    )
    .unwrap_err();
    assert!(err.contains("custom shape 0 parent is"), "{err}");

    // 5. Lost preserved state (pad net dropped on readback).
    let mut changes = make_changes(ISSUE_85_BEFORE_NT1);
    let mut dropped_net = decode_captured_footprint(ISSUE_85_AFTER_NT1);
    for item in &mut dropped_net.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            pad.net = None;
            *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
        }
    }
    let err = verify_post_commit_readback(
        &[builders::pack_any(
            &dropped_net,
            "kiapi.board.types.FootprintInstance",
        )],
        &mut changes,
        true,
    )
    .unwrap_err();
    assert!(err.contains("did not preserve pad_nets"), "{err}");
    assert!(
        !changes[0].preserved.pad_nets,
        "change.preserved reflects observed readback, not request"
    );
}

/// Pre-10.0.6 compatibility: KiCad 10.0.5 does not populate `parent`
/// fields before or after `UpdateItems`, so apply accepts `parent: None`.
#[tokio::test]
async fn served_apply_on_kicad_10_0_5_accepts_absent_parent_fields() {
    let (_temp, board, items) = plan_fixture();
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![items[2].clone()],
        false,
        true,
        (10, 0, 5),
        false,
        None,
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(
        &served_call(
            &handler,
            serde_json::json!({ "board": board, "references": ["SW1"] }),
        )
        .await,
    );
    assert_eq!(plan["status"], "ready", "{plan}");

    let applied = served_call(
        &handler,
        serde_json::json!({
            "board": board,
            "references": ["SW1"],
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(!applied.is_error, "{body}");
    assert_eq!(body["status"], "applied", "{body}");
}

/// `PreservedState::derive` handles KiCad readback normalization for
/// rotation (-90° vs 270°) and overrides (None vs default inherited), and
/// catches a dropped net on one pad of a shared pad number.
#[test]
fn preserved_state_normalizes_rotation_overrides_and_checks_duplicate_pad_numbers() {
    let mut before = decode_captured_footprint(ISSUE_85_BEFORE_NT1);
    before.orientation = Some(kiapi::common::types::Angle {
        value_degrees: -90.0,
    });
    before.overrides = None;

    let mut after = decode_captured_footprint(ISSUE_85_AFTER_NT1);
    after.orientation = Some(kiapi::common::types::Angle {
        value_degrees: 270.0,
    });
    after.overrides = Some(kiapi::board::types::FootprintDesignRuleOverrides {
        zone_connection: kiapi::board::types::ZoneConnectionStyle::ZcsInherited as i32,
        ..Default::default()
    });
    let old_nets = BTreeMap::from([
        ("1".to_string(), builders::net("GND", 1)),
        ("2".to_string(), builders::net("AGND", 2)),
    ]);
    let preserved = PreservedState::derive(&before, &after, &old_nets);
    assert!(preserved.rotation, "270° matches -90°");
    assert!(
        preserved.instance_overrides,
        "default inherited overrides match None"
    );
    assert!(preserved.pad_nets);

    // Duplicate pad "1": one loses its net while a second keeps it — test
    // both orders so neither a first-wins nor a last-wins check masks it.
    let mut pad1_without_net = decoded_pads(&after)
        .into_iter()
        .find(|pad| pad.number == "1")
        .unwrap();
    pad1_without_net.net = None;
    let packed_netless = builders::pack_any(&pad1_without_net, "kiapi.board.types.Pad");

    let mut dup_first = after.clone();
    dup_first
        .definition
        .as_mut()
        .unwrap()
        .items
        .insert(0, packed_netless.clone());
    assert!(
        !PreservedState::derive(&before, &dup_first, &old_nets).pad_nets,
        "dropping net on the first of two pads sharing a number must fail pad_nets"
    );

    let mut dup_last = after.clone();
    dup_last
        .definition
        .as_mut()
        .unwrap()
        .items
        .push(packed_netless);
    assert!(
        !PreservedState::derive(&before, &dup_last, &old_nets).pad_nets,
        "dropping net on the last of two pads sharing a number must fail pad_nets"
    );
}

/// Pre-10.0.6 fallback: even when the reported KiCad version is `< 10.0.6`,
/// if the pre-update footprint already carried child `parent` KIIDs, a
/// readback that drops them (`parent: None`) returns
/// `mutation_outcome_uncertain`.
#[tokio::test]
async fn served_apply_on_pre_10_0_6_requires_child_parents_when_before_had_them() {
    let (_temp, board) = issue_85_project();
    let before_nt1 = builders::pack_any(
        &decode_captured_footprint(ISSUE_85_BEFORE_NT1),
        "kiapi.board.types.FootprintInstance",
    );
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![before_nt1],
        false,
        true,
        (10, 0, 5),
        false, // echo request verbatim (rebuilt children have parent: None)
        None,
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(plan["status"], "ready", "{plan}");

    let applied = served_call(
        &handler,
        serde_json::json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(applied.is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("unexpected child parent KIIDs"),
        "{body}"
    );
}

/// The readback compares every text effect it records: one field changed
/// alone is a mismatch, and differences below the nanometre rounding are not
/// (#1082).
#[test]
fn each_compared_text_effect_alone_is_a_readback_mismatch() {
    let expected = TextEffects {
        position_mm: [145.0, 95.0],
        angle_degrees: 30.0,
        size_mm: [1.0, 1.2],
        thickness_mm: Some(0.15),
        bold: false,
        italic: false,
        mirrored: false,
        keep_upright: false,
        horizontal_alignment: "HA_CENTER",
        vertical_alignment: "VA_CENTER",
    };
    assert!(effects_match(&expected.clone(), &expected));
    assert!(effects_match(
        &TextEffects {
            position_mm: [145.000_000_000_1, 95.0],
            size_mm: [1.0, 1.200_000_000_1],
            ..expected.clone()
        },
        &expected
    ));
    let one_field_changed = [
        (
            "position x",
            TextEffects {
                position_mm: [145.001, 95.0],
                ..expected.clone()
            },
        ),
        (
            "position y",
            TextEffects {
                position_mm: [145.0, 95.001],
                ..expected.clone()
            },
        ),
        (
            "width",
            TextEffects {
                size_mm: [1.1, 1.2],
                ..expected.clone()
            },
        ),
        (
            "height",
            TextEffects {
                size_mm: [1.0, 1.3],
                ..expected.clone()
            },
        ),
        (
            "thickness",
            TextEffects {
                thickness_mm: Some(0.2),
                ..expected.clone()
            },
        ),
        (
            "no thickness",
            TextEffects {
                thickness_mm: None,
                ..expected.clone()
            },
        ),
        (
            "angle",
            TextEffects {
                angle_degrees: 31.0,
                ..expected.clone()
            },
        ),
        (
            "bold",
            TextEffects {
                bold: true,
                ..expected.clone()
            },
        ),
        (
            "italic",
            TextEffects {
                italic: true,
                ..expected.clone()
            },
        ),
        (
            "mirrored",
            TextEffects {
                mirrored: true,
                ..expected.clone()
            },
        ),
        (
            "keep upright",
            TextEffects {
                keep_upright: true,
                ..expected.clone()
            },
        ),
        (
            "horizontal alignment",
            TextEffects {
                horizontal_alignment: "HA_LEFT",
                ..expected.clone()
            },
        ),
        (
            "vertical alignment",
            TextEffects {
                vertical_alignment: "VA_TOP",
                ..expected.clone()
            },
        ),
    ];
    for (what, observed) in one_field_changed {
        assert!(!effects_match(&observed, &expected), "{what}");
    }
}
