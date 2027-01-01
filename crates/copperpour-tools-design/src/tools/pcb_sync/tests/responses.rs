use super::*;
use crate::test_support::RecordingCaptureSink;
use copperpour_ipc::proto::kiapi::common::ApiStatusCode;
use copperpour_tool_api::hooks::IssueReportingHook;
use std::sync::Arc;

/// #688 through the served boundary: a part the board lacks is staged
/// 5 mm to the right of what KiCad holds, measured item by item.
///
/// KiCad answers `GetBoundingBox` only for the KIIDs a request names. The
/// snapshot used to send an empty request, read the empty answer as an
/// empty board, and stage every addition beside the page origin instead.
#[tokio::test]
async fn additions_are_staged_beside_the_board_kicad_holds() {
    // An outline away from the origin, as a real board is.
    let served = ServedSync::holding_outline(Some((100.0, 80.0, 50.0, 40.0))).await;

    let plan = served
        .dry_run(&exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]))
        .await;

    assert_eq!(plan["status"], "ready", "{plan:#}");
    let added = &plan["changes"][0];
    assert_eq!(added["kind"], "add", "{plan:#}");
    let x = added["position"]["x"].as_f64().unwrap();
    let y = added["position"]["y"].as_f64().unwrap();
    // The staging column starts 5 mm past the board's right edge (150 mm)
    // and the first part's box starts there.
    assert!(x > 155.0 && x < 165.0, "staged at x = {x}: {plan:#}");
    // Stacked down from the board's top edge (80 mm), not from y = 0.
    assert!(y > 80.0 && y < 90.0, "staged at y = {y}: {plan:#}");
}

/// #688's disclosure in its sync consumer. On a board KiCad 10.0.5 holds,
/// additions are staged beside what KiCad measured, and the dry run says
/// that is not the whole board: tables and generators were not listed.
#[tokio::test]
async fn staging_names_the_classes_kicad_would_not_list() {
    let served = ServedSync::refusing(Some((100.0, 80.0, 50.0, 40.0)), kicad_10_refusals()).await;

    let plan = served
        .dry_run(&exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]))
        .await;

    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(
        plan["staging"],
        serde_json::json!({
            "basis": "partial_geometry",
            "unavailable_item_classes": [refused_class("tables"), refused_class("generators")],
        }),
        "{plan:#}"
    );
    // Still staged beside the measured outline.
    let x = plan["changes"][0]["position"]["x"].as_f64().unwrap();
    assert!(x > 155.0 && x < 165.0, "staged at x = {x}: {plan:#}");
}

/// On KiCad 10.0.7+, tables are listed and measured, so additions are
/// staged to the right of a table extending past the board outline and
/// `staging.unavailable_item_classes` names only generators.
#[tokio::test]
async fn staging_measures_tables_when_kicad_lists_them() {
    use copperpour_ipc::proto::kiapi::common::types::KiCadObjectType as Kind;

    let served = ServedSync::build(
        Some((100.0, 80.0, 50.0, 40.0)),
        vec![("board-table", (200.0, 80.0, 30.0, 20.0))],
        vec![Kind::KotPcbGenerator],
        Readback::AsSent,
        HeldBoard::default(),
    )
    .await;

    let plan = served
        .dry_run(&exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]))
        .await;

    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(
        plan["staging"],
        serde_json::json!({
            "basis": "partial_geometry",
            "unavailable_item_classes": [refused_class("generators")],
        }),
        "{plan:#}"
    );
    // Staged past the table's right edge (230 mm), not the outline's (150 mm).
    let x = plan["changes"][0]["position"]["x"].as_f64().unwrap();
    assert!(x > 235.0 && x < 245.0, "staged at x = {x}: {plan:#}");
}

/// A board where KiCad measured nothing but would not list some classes is
/// not called empty: it may hold tables or generators. Staging still starts
/// at the origin, and the response says why.
#[tokio::test]
async fn a_board_with_nothing_measured_is_not_reported_empty() {
    let served = ServedSync::refusing(None, kicad_10_refusals()).await;

    let plan = served
        .dry_run(&exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]))
        .await;

    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["staging"]["basis"], "no_measured_geometry", "{plan:#}");
    assert_eq!(
        plan["staging"]["unavailable_item_classes"],
        serde_json::json!([refused_class("tables"), refused_class("generators")])
    );
    let x = plan["changes"][0]["position"]["x"].as_f64().unwrap();
    assert!(
        x > 5.0 && x < 15.0,
        "staged from the origin, x = {x}: {plan:#}"
    );
}

/// The controls: a KiCad that lists every class reports a board it measured
/// as complete, and one holding nothing as empty, with no classes named.
#[tokio::test]
async fn a_board_whose_every_class_was_listed_is_complete_or_empty() {
    let measured = ServedSync::holding_outline(Some((100.0, 80.0, 50.0, 40.0))).await;
    let plan = measured
        .dry_run(&exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]))
        .await;
    assert_eq!(
        plan["staging"],
        serde_json::json!({ "basis": "complete_geometry", "unavailable_item_classes": [] }),
        "{plan:#}"
    );

    let empty = ServedSync::new().await;
    let plan = empty
        .dry_run(&exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]))
        .await;
    assert_eq!(
        plan["staging"],
        serde_json::json!({ "basis": "empty_board", "unavailable_item_classes": [] }),
        "{plan:#}"
    );
}

/// #1199: 853 additions beside the issue's 85.6 × 123.6 mm board went in
/// one column to y = 5,600 mm, past the ±2,147.48 mm KiCad keeps, where KiCad
/// moved them 2^32 nm onto other parts. They are packed in bounded columns
/// now: every box is in range and none overlaps another.
#[test]
fn a_large_import_is_staged_in_range_without_overlaps() {
    let (mut plan, prepared) = the_issues_853_additions();
    let extent = prepared[STOCK_0603].extent;
    // The box holds the fixture's courtyard, `(fp_rect (start -1.48 -0.73)
    // (end 1.48 0.73))` on F.CrtYd.
    assert!(extent.min_x <= -1.48 && extent.max_x >= 1.48, "{extent:?}");
    assert!(extent.min_y <= -0.73 && extent.max_y >= 0.73, "{extent:?}");
    let board = Bounds {
        min_x: 0.0,
        min_y: 0.0,
        max_x: 85.6,
        max_y: 123.6,
    };

    let out_of_range = restage_additions(&mut plan, &prepared, board);

    assert!(out_of_range.is_empty(), "{out_of_range:?}");
    let boxes = plan
        .changes
        .iter()
        .map(|change| match change {
            PlannedChange::Add { position, .. } => (
                position.x + extent.min_x,
                position.y + extent.min_y,
                position.x + extent.max_x,
                position.y + extent.max_y,
            ),
            other => panic!("only additions were planned: {other:?}"),
        })
        .collect::<Vec<_>>();
    const GAP: f64 = 5.0 - 1e-9;
    for (index, a) in boxes.iter().enumerate() {
        assert!(a.0 >= board.max_x + GAP && a.1 >= board.min_y, "{a:?}");
        assert!(a.2.max(a.3) < 2_147.0, "{a:?}");
        for b in &boxes[index + 1..] {
            assert!(
                b.0 - a.2 >= GAP || a.0 - b.2 >= GAP || b.1 - a.3 >= GAP || a.1 - b.3 >= GAP,
                "{a:?} is within 5 mm of {b:?}"
            );
        }
    }
}

/// A pad's copper counts in its footprint's box even where it reaches past
/// every drawing. KiCad 10.0.8's stock `OptoDevice:Osram_SFH2201` has pad 1
/// at x = -2.265 mm, a custom pad whose polygon reaches (0.4, 1.7) from it:
/// past the courtyard's left edge at -2.925 mm.
#[test]
fn a_custom_pad_reaching_past_the_drawings_is_in_the_box() {
    let part = prepare_footprint_source(include_str!(
        "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_kicad10.kicad_mod"
    ))
    .unwrap();

    let reach = 0.4_f64.hypot(1.7);
    assert!(
        part.extent.min_x <= -2.265 - reach + 1e-9,
        "{:?}",
        part.extent
    );
}

/// Columns as tall as the coordinate limit allows are tried before a plan is
/// refused: beside a board ending at x = 2,000 mm, the first columns for 853
/// parts would reach x = 2,230 mm, while full-height ones fit (#1199).
#[test]
fn staging_runs_columns_to_the_limit_before_refusing() {
    let (mut plan, prepared) = the_issues_853_additions();
    let board = Bounds {
        min_x: 1_900.0,
        min_y: 0.0,
        max_x: 2_000.0,
        max_y: 100.0,
    };

    let out_of_range = restage_additions(&mut plan, &prepared, board);

    assert!(out_of_range.is_empty(), "{out_of_range:?}");
}

/// #1199's import: 853 stock 0603s, the 0603 prepared from KiCad's own file.
fn the_issues_853_additions() -> (SyncPlan, BTreeMap<String, PreparedFootprint>) {
    let part = prepare_footprint_source(include_str!(
        "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
    ))
    .unwrap();
    let plan = plan_adding(
        (0..853)
            .map(|index| planned_add(&format!("C{index}"), STOCK_0603, &["1", "2"]))
            .collect(),
    );
    (plan, BTreeMap::from([(STOCK_0603.to_string(), part)]))
}

/// A plan whose staged additions would pass KiCad's coordinate limit is
/// refused before anything is sent (#1199), as a typed `plan_blocked` error
/// that is not captured as a bug. The board ends at x = 2,140 mm, so the
/// first part's anchor (about 2,146.5 mm) is in range but its box reaches past
/// 2,147.48 mm.
#[tokio::test]
async fn staging_past_the_coordinate_limit_is_refused_before_the_commit() {
    let served = ServedSync::holding_outline(Some((2_135.0, 0.0, 5.0, 5.0))).await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]);

    let report = tempfile::tempdir().unwrap();
    let output = report.path().join("sync.json");

    let planned = served.dry_run_result(&netlist).await;
    let applied = served
        .sync(
            &netlist,
            serde_json::json!({
                "dry_run": false,
                "expected_plan_revision": planned.1["plan_revision"],
                "output": output.to_string_lossy(),
            }),
        )
        .await;

    for (is_error, response) in [&planned, &applied] {
        assert!(*is_error, "{response:#}");
        assert_eq!(response["error"]["kind"], "plan_blocked", "{response:#}");
        assert_eq!(response["error"]["operation"], "update_pcb_from_schematic");
        assert_eq!(
            response["message"],
            "1 addition(s) would be staged past KiCad's coordinate limit; no PCB change was sent."
        );
        assert_eq!(response["status"], "conflict", "{response:#}");
        assert_eq!(response["changes"], serde_json::json!([]), "{response:#}");
        let diagnostic = &response["diagnostics"][0];
        assert_eq!(diagnostic["code"], "staging_out_of_range", "{response:#}");
        assert_eq!(diagnostic["reference"], "C1");
        assert_eq!(
            response["error"]["reasons"],
            serde_json::json!([diagnostic["message"]])
        );
        // The box starts 5 mm past the board, so the anchor is in range.
        let message = diagnostic["message"].as_str().unwrap();
        assert!(message.contains("across x 2145.000.."), "{message}");
        assert_eq!(response["outcome"]["status"], "failed", "{response:#}");
        assert_eq!(response["outcome"]["retry"]["scope"], "whole_request");
        assert_eq!(response["outcome"]["retry"]["safe"], true);
    }
    // The file `output` asks for holds the refusal the apply returned.
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&output).unwrap()).unwrap();
    assert_eq!(written, applied.1);
    assert_eq!(served.sent("BeginCommit"), 0);
    assert_eq!(served.sent("CreateItems"), 0);
    {
        assert!(reporter.captured().is_empty());
        // Capture is on: an unexpected failure through the same handler is
        // queued.
        let (is_error, _) = served.dry_run_result("(export (version \"E\"))").await;
        assert!(is_error);
        assert_eq!(reporter.captured().len(), 1);
    }
}

/// A refusal before the board was read has no staging to report, and
/// says so with `null` rather than a basis it never measured.
#[test]
fn a_plan_that_never_reached_the_board_reports_no_staging() {
    let plan = plan_adding(Vec::new());
    let body = match &sync_response(
        &plan,
        "conflict",
        1,
        &ResponseOptions::default(),
        Path::new("test.kicad_pcb"),
        SyncExecution::Preview,
    )
    .content[0]
    {
        ToolContent::Text { text } => serde_json::from_str::<serde_json::Value>(text).unwrap(),
        _ => panic!("sync response was not JSON text"),
    };
    assert_eq!(body["staging"], serde_json::Value::Null);
}

/// A refusal before any plan exists (saved hierarchy, netlist export, IPC
/// preflight) went out with a hand-built diagnostic of only `code` and
/// `message`, so the responses that say least were also the ones missing
/// the fields every other diagnostic carries. One constructor builds them
/// all now. The whole object is compared: indexing a missing key yields
/// `null` as well, so a per-field check could not tell absent from null.
#[tokio::test]
async fn a_preflight_refusal_has_the_same_diagnostic_fields_through_the_served_dispatch() {
    let served = ServedSync::new().await;

    // An export with no components section fails the netlist preflight.
    let (is_error, refused) = served.dry_run_result("(export (version \"E\"))").await;

    assert!(is_error, "{refused:#}");
    assert_eq!(refused["status"], "conflict");
    let message = refused["diagnostics"][0]["message"].as_str().unwrap();
    assert!(message.starts_with("netlist preflight failed"), "{message}");
    assert_eq!(
        refused["diagnostics"],
        serde_json::json!([{
            "code": "preflight_conflict",
            "message": message,
            "reference": null,
            "references": [],
            "footprint_id": null
        }])
    );

    // The same keys as a diagnostic from planning, so one reader serves both.
    let planned = served
        .dry_run(&exported_netlist(&[("U1", TEXAS_VQFN, &["1"])]))
        .await;
    let keys = |diagnostic: &serde_json::Value| {
        diagnostic
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        keys(&refused["diagnostics"][0]),
        keys(&planned["diagnostics"][0])
    );
}

#[tokio::test]
async fn sync_reports_create_rejection_after_acknowledged_drop() {
    let served = ServedSync::reading_back(Readback::RefuseCreation).await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = exported_netlist(&[("C1", STOCK_0603, &["1", "2"])]);
    let before = std::fs::read(&served.board).unwrap();
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["status"], "ready", "{plan}");
    let (is_error, result) = served
        .sync(
            &netlist,
            serde_json::json!({
                "dry_run": false, "expected_plan_revision": plan["plan_revision"],
            }),
        )
        .await;
    assert!(is_error);
    assert_eq!(result["error"]["kind"], "handler_error");
    assert_captured_handler_error(&reporter);
    let recovery = &result["recovery"];
    assert_eq!(recovery["cause"], "kicad_api_rejection", "{result}");
    assert_eq!(recovery["mutation_outcome"], "unknown");
    assert_eq!(recovery["evidence"]["rollback"], "confirmed");
    assert_eq!(result["outcome"]["status"], "uncertain");
    assert_eq!(result["outcome"]["retry"]["scope"], "inspect_target");
    assert_eq!(result["plan_revision"], plan["plan_revision"]);
    assert_eq!(result["changes"][0]["reference"], "C1");
    assert_eq!(
        recovery["evidence"]["rejected_items"][0]["status"],
        "ISC_INVALID_DATA"
    );
    assert_eq!(served.sent("CreateItems"), 1);
    assert_eq!(served.sent("EndCommit"), 1);
    assert_eq!(served.sent("UpdateItems"), 0);
    assert!(served.held.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(&served.board).unwrap(), before);
}

#[tokio::test]
async fn sync_captures_a_create_item_rejection_when_drop_is_unconfirmed() {
    let served = ServedSync::reading_back(Readback::RefuseCreation).await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = additions(1);
    let plan = served.dry_run(&netlist).await;
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::DropWrongReplyType);
    let (is_error, reply) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;

    assert!(is_error, "{reply:#}");
    assert_eq!(reply["error"]["kind"], "ipc_outcome_unknown");
    assert_eq!(reply["recovery"]["evidence"]["rollback"], "unconfirmed");
    assert_eq!(reply["outcome"]["status"], "uncertain");
    assert_eq!(reply["update_started"], true);
    assert_eq!(reply["outcome"]["retry"]["safe"], false);
    assert_eq!(reply["outcome"]["retry"]["scope"], "inspect_target");
    assert_eq!(served.sent("CreateItems"), 1);
    assert_eq!(served.sent("UpdateItems"), 0);
    assert_eq!(served.sent("EndCommit"), 1);
    assert_captured_uncertainty(&reporter, &reply);
}

#[tokio::test]
async fn sync_does_not_verify_a_footprint_with_an_unreadable_pad() {
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    let mut footprint =
        FootprintInstance::decode(schematic_backed_resistor().value.as_slice()).unwrap();
    // Keep an existing footprint whose unconnected pads lack the optional
    // metadata that could independently expose an unreadable child.
    for child in &mut footprint.definition.as_mut().unwrap().items {
        if copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
            let mut pad = Pad::decode(child.value.as_slice()).unwrap();
            pad.net = None;
            pad.symbol_pin = None;
            pad.fab_property = 0;
            if let Some(stack) = &mut pad.pad_stack {
                stack.zone_settings = None;
            }
            child.value = pad.encode_to_vec();
        }
    }
    let served = ServedSync::holding(HeldBoard {
        footprints: vec![copperpour_ipc::builders::pack_any(
            &footprint,
            "kiapi.board.types.FootprintInstance",
        )],
        ..HeldBoard::default()
    })
    .await;
    let mut netlist = r1_on_beside_c1("Resistor_SMD:R_0402").replace("\"10k\"", "\"22k\"");
    netlist.truncate(netlist.find("\n  (nets").unwrap());
    netlist.push_str("\n  (nets))");
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["coverage"]["footprints_added"]["planned"], 1);
    assert_eq!(plan["coverage"]["footprints_updated"]["planned"], 1);
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::UpdatedFootprintUnreadablePad);
    let (is_error, reply) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;

    assert!(is_error, "{reply:#}");
    assert_eq!(reply["status"], "applied");
    assert_eq!(reply["outcome"]["status"], "uncertain");
    assert_eq!(reply["outcome"]["retry"]["scope"], "inspect_target");
    assert_eq!(reply["coverage"]["footprints_updated"]["applied"], 0);
    // The independently readable C1 still earns credit.
    assert_eq!(reply["coverage"]["footprints_added"]["applied"], 1);
    assert!(
        reply["diagnostics"].as_array().unwrap().iter().any(|note| {
            note["code"] == "apply_readback_unchecked"
                && note["message"]
                    .as_str()
                    .unwrap()
                    .contains("'R1' has 1 unreadable pad")
        }),
        "{reply:#}"
    );
}

#[tokio::test]
async fn sync_cannot_verify_a_footprint_missing_after_the_commit() {
    let netlist = additions(1);
    for (readback, reason) in [
        (
            Readback::NoCreatedFootprints,
            "not found in the live board readback",
        ),
        (Readback::WithoutOrientation, "no verified orientation"),
    ] {
        let served = ServedSync::reading_back(readback).await;
        let plan = served.dry_run(&netlist).await;
        let (is_error, applied) = served
            .sync(
                &netlist,
                json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
            )
            .await;

        assert!(is_error, "{applied:#}");
        assert_eq!(applied["status"], "applied");
        assert_eq!(applied["outcome"]["status"], "uncertain");
        assert_eq!(applied["coverage"]["footprints_added"]["applied"], 0);
        assert_eq!(applied["coverage"]["footprints_added"]["planned"], 1);
        assert_eq!(applied["outcome"]["retry"]["scope"], "inspect_target");
        let diagnostic = applied["diagnostics"].as_array().unwrap().last().unwrap();
        assert_eq!(diagnostic["code"], "apply_readback_unchecked");
        assert!(diagnostic["message"].as_str().unwrap().contains(reason));
        assert_eq!(served.sent("EndCommit"), 1);
    }
}

#[tokio::test]
async fn a_staged_addition_cannot_confirm_a_noop_sync() {
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = additions(1);
    let plan = served.dry_run(&netlist).await;
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CommandUnready(
        "EndCommit",
        ApiStatusCode::AsBusy,
    ));
    let apply = |plan: &serde_json::Value| json!({"dry_run":false, "expected_plan_revision":plan["plan_revision"]});
    let (failed, first) = served.sync(&netlist, apply(&plan)).await;
    assert!(failed, "{first}");
    let after = served.dry_run(&netlist).await;
    assert_eq!(after["status"], "noop", "{after}");
    let count = reporter.captured().len();
    let (failed, blocked) = served.sync(&netlist, apply(&after)).await;
    assert!(failed, "{blocked}");
    assert!(
        blocked["message"]
            .as_str()
            .unwrap()
            .contains("staged changes")
    );
    assert_eq!(blocked["error"]["kind"], "ipc_outcome_unknown", "{blocked}");
    assert_eq!(blocked["plan_revision"], after["plan_revision"]);
    assert_eq!(blocked["update_started"], false);
    assert_eq!(blocked["outcome"]["retry"]["safe"], false);
    assert_eq!(reporter.captured().len(), count);
    assert_eq!(served.sent("BeginCommit"), 1);
    assert_eq!(served.sent("CreateItems"), 1);
    assert_eq!(served.sent("EndCommit"), 2);
}

#[tokio::test]
async fn sync_distinguishes_an_invalid_recovery_snapshot_from_an_unknown_commit() {
    let netlist = additions(1);
    for (fault, began, started) in [
        (SyncReplyFault::PreCommitSnapshot, false, false),
        (SyncReplyFault::BeginWrongReplyType, true, false),
        (SyncReplyFault::BeginMissingId, true, false),
        (SyncReplyFault::PublishWrongReplyType, true, true),
    ] {
        let served = ServedSync::new().await;
        let reporter = isolated_sync_reporter(&served);
        let before = std::fs::read(&served.board).unwrap();
        let plan = served.dry_run(&netlist).await;
        assert_eq!(plan["status"], "ready");
        *served.reply_fault.lock().unwrap() = Some(fault);
        let (is_error, applied) = served
            .sync(
                &netlist,
                json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
            )
            .await;

        assert!(is_error, "{applied:#}");
        {
            if began {
                assert_captured_uncertainty(&reporter, &applied);
            } else {
                assert!(reporter.captured().is_empty(), "{applied:#}");
            }
        }
        assert_eq!(served.sent("BeginCommit"), usize::from(began));
        assert_eq!(served.sent("CreateItems"), usize::from(started));
        assert_eq!(served.sent("UpdateItems"), 0);
        assert_eq!(served.sent("DeleteItems"), 0);
        assert_eq!(served.sent("EndCommit"), usize::from(started));
        assert_eq!(std::fs::read(&served.board).unwrap(), before);
        if began {
            assert_eq!(applied["error"]["kind"], "ipc_outcome_unknown");
            assert_eq!(applied["outcome"]["status"], "uncertain");
            assert_eq!(applied["outcome"]["retry"]["safe"], false);
            assert_eq!(applied["outcome"]["retry"]["scope"], "inspect_target");
            assert_eq!(applied["plan_revision"], plan["plan_revision"]);
            assert_eq!(applied["update_started"], started);
            if fault == SyncReplyFault::BeginMissingId {
                assert!(
                    applied["error"]["reason"]
                        .as_str()
                        .unwrap()
                        .contains("without a commit identifier")
                );
            }
            let after = served.dry_run(&netlist).await;
            assert_eq!(after["status"], if started { "noop" } else { "ready" });
            assert_eq!(after["outcome"]["status"], "complete");
            if fault == SyncReplyFault::BeginMissingId {
                // A follow-up sync read the board while the earlier commit was
                // unresolved, so it refuses locally without sending BeginCommit
                // or capturing another report.
                let (failed, result) = served
                    .sync(
                        &netlist,
                        json!({
                            "dry_run": false, "expected_plan_revision": after["plan_revision"]
                        }),
                    )
                    .await;
                assert!(failed, "{result}");
                assert_eq!(result["error"]["kind"], "ipc_outcome_unknown", "{result}");
                assert!(
                    result["error"]["reason"]
                        .as_str()
                        .unwrap()
                        .contains("staged changes")
                );
                assert_eq!(result["outcome"]["status"], "uncertain");
                assert_eq!(result["outcome"]["retry"]["safe"], false);
                assert!(!result["message"].as_str().unwrap().contains("then retry"));
                assert_eq!(result["plan_revision"], after["plan_revision"]);
                assert_eq!(result["update_started"], false);
                assert_eq!(reporter.captured().len(), 1);
                assert_eq!(served.sent("BeginCommit"), 1);
                assert_eq!(served.sent("EndCommit"), 0);
                assert_eq!(served.sent("UpdateItems"), 0);
            }
            assert_eq!(served.sent("CreateItems"), usize::from(started));
        } else {
            assert_eq!(applied["status"], "conflict");
            assert_eq!(applied["outcome"]["status"], "failed");
            assert_eq!(applied["outcome"]["retry"]["scope"], "whole_request");
            assert!(
                applied["diagnostics"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("unexpected SaveDocumentToString response type"),
                "{applied:#}"
            );
            assert!(served.sent_footprints().is_empty());
        }
    }
}

fn isolated_sync_reporter(served: &ServedSync) -> Arc<RecordingCaptureSink> {
    RecordingCaptureSink::install(&served.handler)
}

fn assert_captured_uncertainty(reporter: &RecordingCaptureSink, reply: &serde_json::Value) {
    let reports = reporter.captured();
    assert_eq!(reports.len(), 1, "expected one capture: {reply:#}");
    assert_eq!(reports[0].tool, "update_pcb_from_schematic");
    assert_eq!(reports[0].error_kind, "ipc_outcome_unknown");
}

fn assert_captured_handler_error(reporter: &RecordingCaptureSink) {
    let reports = reporter.captured();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].tool, "update_pcb_from_schematic");
    assert_eq!(reports[0].error_kind, "handler_error");
}

#[tokio::test]
async fn sync_refuses_an_outcome_unknown_recovery_snapshot_before_begin() {
    // An add-only sync reads no other snapshot, so this one alone must be a board.
    for (fault, held_text, detail) in [
        (
            Some(SyncReplyFault::RecoverySnapshotMissingStatus),
            None,
            "response is missing its status",
        ),
        (
            None,
            Some("(kicad_sch (version 20250114))"),
            "not a kicad_pcb document",
        ),
        (
            None,
            Some("kicad_pcb (version 20250114)"),
            "not a kicad_pcb document",
        ),
        (None, Some("(kicad_pcb (footprint"), "does not parse"),
    ] {
        let served = ServedSync::new().await;
        let reporter = isolated_sync_reporter(&served);
        {
            // Prove capture works in this sink independently of notice delivery.
            reporter.capture_tool_error(
                served.handler.context(),
                "capture_control",
                "handler_error",
                "synthetic positive control",
                &[],
            );
            let reports = reporter.captured();
            assert_eq!(reports.len(), 1);
        }
        let netlist = additions(1);
        let before = std::fs::read(&served.board).unwrap();
        let plan = served.dry_run(&netlist).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        *served.reply_fault.lock().unwrap() = fault;
        if let Some(text) = held_text {
            served.hold_board_text(text);
        }
        let (is_error, refused) = served
            .sync(
                &netlist,
                json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
            )
            .await;

        assert!(is_error, "{refused:#}");
        assert_eq!(refused["status"], "conflict", "{refused:#}");
        assert_eq!(refused["outcome"]["status"], "failed");
        {
            let reports = reporter.captured();
            assert_eq!(reports.len(), 1, "the refusal added a report");
            assert_eq!(reports[0].tool, "capture_control");
        }
        assert_eq!(refused["error"]["kind"], "plan_blocked");
        assert_eq!(refused["error"]["operation"], "update_pcb_from_schematic");
        let reason = refused["diagnostics"][0]["message"].as_str().unwrap();
        assert_eq!(refused["error"]["reasons"], json!([reason]));
        assert_eq!(refused["diagnostics"][0]["code"], "preflight_conflict");
        assert!(
            reason.contains("pre-commit recovery snapshot"),
            "{refused:#}"
        );
        assert!(reason.contains(detail), "{refused:#}");
        assert!(!reason.contains("Do not retry"), "{refused:#}");
        assert_eq!(served.sent("SaveDocumentToString"), 1);
        assert_eq!(served.sent("BeginCommit"), 0);
        assert_eq!(served.sent("CreateItems"), 0);
        assert_eq!(served.sent("EndCommit"), 0);
        assert_eq!(std::fs::read(&served.board).unwrap(), before);
    }
}

#[tokio::test]
async fn sync_keeps_a_command_level_begin_rejection_kindless() {
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = additions(1);
    let before = std::fs::read(&served.board).unwrap();
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::BeginRejected);
    let (is_error, refused) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;

    assert!(is_error, "{refused:#}");
    assert_eq!(refused["status"], "conflict");
    assert!(refused.get("error").is_none(), "{refused:#}");
    assert_eq!(refused["outcome"]["status"], "failed");
    assert_eq!(refused["diagnostics"][0]["code"], "preflight_conflict");
    let reason = refused["diagnostics"][0]["message"].as_str().unwrap();
    assert!(reason.contains("test rejected begin commit"), "{refused:#}");
    assert_eq!(served.sent("BeginCommit"), 1);
    assert_eq!(served.sent("CreateItems"), 0);
    assert_eq!(served.sent("UpdateItems"), 0);
    assert_eq!(served.sent("EndCommit"), 0);
    assert_eq!(std::fs::read(&served.board).unwrap(), before);
    assert_captured_handler_error(&reporter);
}

/// What the saved schematic or its netlist holds that the caller must fix
/// is served with its kind before KiCad is asked anything, and is not
/// reported (#1062). A netlist the sync cannot read is still reported.
#[tokio::test]
async fn sync_serves_a_design_refusal_with_its_kind_and_no_report() {
    let fixture = |name: &str| {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour-core/tests/fixtures");
        std::fs::read(fixtures.join(name)).unwrap()
    };
    let hierarchy = fixture("pcb_sync_root_prefix_kicad10/root.kicad_sch");
    let truncated = &hierarchy[..hierarchy.len() / 2];
    let multi_unit = String::from_utf8(fixture(
        "pcb_sync_multi_unit_keyed_kicad10/kk_sync.kicad_sch",
    ))
    .unwrap();
    // U1's unit 5 differs from its other units in one flag.
    let start = multi_unit.find("(unit 5)").unwrap();
    let unit_5 = &multi_unit[start..start + multi_unit[start..].find("(uuid").unwrap()];
    let [bom, board, dnp] = [
        ("(in_bom yes)", "(in_bom no)"),
        ("(on_board yes)", "(on_board no)"),
        ("(dnp no)", "(dnp yes)"),
    ]
    .map(|(from, to)| multi_unit.replacen(unit_5, &unit_5.replace(from, to), 1));
    let valid = additions(1);
    type Setup<'a> = &'a dyn Fn(&Path, &Path);
    // What the project holds, the export, the kind, and the `error` field
    // naming a file, with that file's name.
    type Case<'a> = (
        &'a str,
        Setup<'a>,
        &'a str,
        &'a str,
        Option<(&'a str, &'a str)>,
    );
    let cases: [Case; 9] = [
        (
            "open in the schematic editor",
            &|_, dir| std::fs::write(dir.join("~carrier.kicad_sch.lck"), "{}").unwrap(),
            valid.as_str(),
            "conflict",
            Some(("paths", "carrier.kicad_sch")),
        ),
        (
            "does not exist",
            &|schematic, _| std::fs::write(schematic, &hierarchy).unwrap(),
            valid.as_str(),
            "file_not_found",
            Some(("path", "stage.kicad_sch")),
        ),
        (
            "contains a cycle",
            &|schematic, dir| {
                std::fs::write(schematic, &hierarchy).unwrap();
                std::fs::write(dir.join("stage.kicad_sch"), &hierarchy).unwrap();
            },
            valid.as_str(),
            "conflict",
            Some(("paths", "stage.kicad_sch")),
        ),
        (
            "cannot load schematic",
            &|schematic, _| std::fs::write(schematic, truncated).unwrap(),
            valid.as_str(),
            "malformed_file",
            Some(("path", "carrier.kicad_sch")),
        ),
        (
            "cannot load schematic",
            &|schematic, _| std::fs::write(schematic, b"(kicad_sch \xff)").unwrap(),
            valid.as_str(),
            "malformed_file",
            Some(("path", "carrier.kicad_sch")),
        ),
        (
            "zero components",
            &|_, _| {},
            "(export (components) (nets))",
            "plan_blocked",
            None,
        ),
        (
            "multi-unit reference U1 has inconsistent board/BOM/position-file/DNP flags",
            &|schematic, _| std::fs::write(schematic, &bom).unwrap(),
            MULTI_UNIT_KEYED,
            "plan_blocked",
            None,
        ),
        (
            "multi-unit reference U1 has inconsistent board/BOM/position-file/DNP flags",
            &|schematic, _| std::fs::write(schematic, &board).unwrap(),
            MULTI_UNIT_KEYED,
            "plan_blocked",
            None,
        ),
        (
            "multi-unit reference U1 has inconsistent board/BOM/position-file/DNP flags",
            &|schematic, _| std::fs::write(schematic, &dnp).unwrap(),
            MULTI_UNIT_KEYED,
            "plan_blocked",
            None,
        ),
    ];
    for (reason, setup, netlist, kind, named) in cases {
        let served = ServedSync::new().await;
        let reporter = isolated_sync_reporter(&served);
        reporter.capture_tool_error(
            served.handler.context(),
            "update_pcb_from_schematic",
            "handler_error",
            "synthetic positive control",
            &[],
        );
        let dir = served.schematic.parent().unwrap().canonicalize().unwrap();
        setup(&served.schematic, &dir);

        let apply = json!({"dry_run": false, "expected_plan_revision": "unplanned"});
        let (is_error, refused) = served.sync(netlist, apply).await;

        assert!(is_error, "{refused:#}");
        assert_eq!(refused["error"]["kind"], kind, "{reason}: {refused:#}");
        assert_eq!(refused["status"], "conflict");
        assert_eq!(refused["outcome"]["status"], "failed");
        assert_eq!(refused["outcome"]["retry"]["scope"], "whole_request");
        assert_eq!(refused["outcome"]["retry"]["safe"], true);
        assert_eq!(refused["diagnostics"][0]["code"], "preflight_conflict");
        let message = refused["diagnostics"][0]["message"].as_str().unwrap();
        assert!(message.contains(reason), "{refused:#}");
        match named {
            Some((field, file)) => {
                let path = copperpour_sexp::paths::display_path(&dir.join(file));
                let path = if field == "paths" {
                    json!([path])
                } else {
                    json!(path)
                };
                assert_eq!(refused["error"][field], path, "{refused:#}");
                match kind {
                    "file_not_found" => assert_eq!(refused["error"]["absolute_path"], path),
                    "malformed_file" => assert!(
                        message.ends_with(
                            refused["error"]["reason"]
                                .as_str()
                                .filter(|r| !r.is_empty())
                                .unwrap()
                        )
                    ),
                    _ => {}
                }
            }
            None => {
                assert_eq!(refused["error"]["operation"], "update_pcb_from_schematic");
                let reasons = refused["error"]["reasons"].as_array().unwrap();
                assert_eq!(reasons.len(), 1, "{refused:#}");
                let refusal = reasons[0].as_str().unwrap();
                assert!(
                    refusal.contains(reason) && message.ends_with(refusal),
                    "{refused:#}"
                );
            }
        }
        assert!(served.commands.lock().unwrap().is_empty());
        {
            let reports = reporter.captured();
            assert_eq!(reports.len(), 1, "the refusal added a report: {refused:#}");
            assert_eq!(reports[0].error_kind, "handler_error");
        }
    }

    // What the design does not cause stays reported: an export the parser
    // cannot read, and a sheet whose file cannot be looked up.
    let symlink_loop = |schematic: &Path, dir: &Path| {
        std::fs::write(schematic, &hierarchy).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("stage.kicad_sch", dir.join("stage.kicad_sch")).unwrap();
        #[cfg(not(unix))]
        let _ = dir;
    };
    let mut unexpected: Vec<(Setup, &str, &str)> = [
        "(export (components (garbage)) (nets))",
        "(export (components) (nets (garbage)))",
        "(export (components))",
        "(kicad_pcb (components) (nets))",
    ]
    .map(|netlist| -> (Setup, &str, &str) {
        (&|_, _| {}, netlist, "holds no component it can read")
    })
    .to_vec();
    if cfg!(unix) {
        unexpected.push((&symlink_loop, valid.as_str(), "cannot check sheet"));
    }
    for (setup, netlist, reason) in unexpected {
        let served = ServedSync::new().await;
        let reporter = isolated_sync_reporter(&served);
        setup(
            &served.schematic,
            &served.schematic.parent().unwrap().canonicalize().unwrap(),
        );
        let (is_error, failed) = served.sync(netlist, json!({})).await;
        assert!(is_error, "{failed:#}");
        assert!(failed.get("error").is_none(), "{failed:#}");
        let message = failed["diagnostics"][0]["message"].as_str().unwrap();
        assert!(message.contains(reason), "{failed:#}");
        assert!(served.commands.lock().unwrap().is_empty());
        assert_captured_handler_error(&reporter);
    }
}

#[tokio::test]
async fn sync_inspects_a_started_batch_after_a_rejected_update() {
    let served = ServedSync::holding(held_with_footprints_without_symbols(false)).await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = r1_on_beside_c1(STOCK_0603);
    let before = std::fs::read(&served.board).unwrap();
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["coverage"]["footprints_added"]["planned"], 1);
    assert_eq!(plan["coverage"]["footprints_updated"]["planned"], 1);
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::UpdateRejected {
        status: ApiStatusCode::AsBadRequest,
        wrong_create_reply_type: false,
    });
    let (is_error, applied) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;

    assert!(is_error, "{applied:#}");
    assert_eq!(
        applied["error"]["kind"], "ipc_outcome_unknown",
        "{applied:#}"
    );
    assert_eq!(applied["outcome"]["status"], "uncertain");
    assert_eq!(applied["update_started"], true);
    assert_eq!(applied["outcome"]["retry"]["safe"], false);
    assert_eq!(applied["outcome"]["retry"]["scope"], "inspect_target");
    {
        assert_captured_uncertainty(&reporter, &applied);
        // Dispatch supplies the diagnostic. Core fingerprints it before storage.
        assert!(
            reporter.captured()[0]
                .message
                .contains(UPDATE_REJECTION_DIAGNOSTIC)
        );
    }
    let reason = applied["error"]["reason"].as_str().unwrap();
    assert!(reason.contains(UPDATE_REJECTION_DIAGNOSTIC), "{applied:#}");
    assert!(reason.contains("changes dropped"), "{applied:#}");
    {
        let commands = served.commands.lock().unwrap();
        let writes: Vec<_> = commands
            .iter()
            .map(String::as_str)
            .filter(|name| {
                matches!(
                    *name,
                    "BeginCommit" | "CreateItems" | "UpdateItems" | "EndCommit"
                )
            })
            .collect();
        assert_eq!(
            writes,
            ["BeginCommit", "CreateItems", "UpdateItems", "EndCommit"]
        );
    }

    // The drop was acknowledged, but the mock still lists the created footprint.
    let fresh = served.dry_run(&netlist).await;
    assert_eq!(fresh["status"], "ready", "{fresh:#}");
    assert_eq!(fresh["coverage"]["footprints_added"]["planned"], 0);
    assert_eq!(fresh["coverage"]["footprints_updated"]["planned"], 1);
    assert_eq!(served.sent("CreateItems"), 1);
    assert_eq!(std::fs::read(&served.board).unwrap(), before);
}

#[tokio::test]
async fn sync_captures_started_update_rejections() {
    use ApiStatusCode::{AsBadRequest, AsUnhandled};

    let reject_update = |status, wrong_create_reply_type| SyncReplyFault::UpdateRejected {
        status,
        wrong_create_reply_type,
    };
    for (fault, creates, netlist) in [
        (
            reject_update(AsBadRequest, false),
            0usize,
            r1_on(STOCK_0603),
        ),
        (
            reject_update(AsUnhandled, false),
            1,
            r1_on_beside_c1(STOCK_0603),
        ),
        (
            reject_update(AsBadRequest, true),
            1,
            r1_on_beside_c1(STOCK_0603),
        ),
        (
            SyncReplyFault::ItemUpdateRejected,
            1,
            r1_on_beside_c1(STOCK_0603),
        ),
    ] {
        let served = ServedSync::holding(held_with_footprints_without_symbols(false)).await;
        let reporter = isolated_sync_reporter(&served);
        let plan = served.dry_run(&netlist).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        assert_eq!(plan["coverage"]["footprints_added"]["planned"], creates);
        assert_eq!(plan["coverage"]["footprints_updated"]["planned"], 1);
        *served.reply_fault.lock().unwrap() = Some(fault);
        let (is_error, reply) = served
            .sync(
                &netlist,
                json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
            )
            .await;

        assert!(is_error, "{reply:#}");
        assert_eq!(reply["error"]["kind"], "ipc_outcome_unknown");
        assert_eq!(reply["outcome"]["status"], "uncertain");
        let reason = reply["error"]["reason"].as_str().unwrap();
        assert!(reason.contains(UPDATE_REJECTION_DIAGNOSTIC), "{reply:#}");
        assert!(!reason.contains("did not begin"), "{reply:#}");
        assert_eq!(served.sent("CreateItems"), creates);
        assert_eq!(served.sent("UpdateItems"), 1);
        assert_eq!(reply["update_started"], true, "{fault:?}: {reply:#}");
        assert_eq!(reply["outcome"]["retry"]["safe"], false);
        assert_eq!(reply["outcome"]["retry"]["scope"], "inspect_target");
        assert_captured_uncertainty(&reporter, &reply);
    }
}

/// An update that would erase data of a newer KiCad is refused before it is
/// sent, so the dropped commit leaves nothing uncertain (#1899).
#[tokio::test]
async fn sync_refuses_a_footprint_with_data_of_a_newer_kicad() {
    let mut held = held_with_footprints_without_symbols(false);
    for item in &mut held.footprints {
        // A field no KiCad has yet.
        prost::encoding::uint32::encode(999, &1, &mut item.value);
    }
    let served = ServedSync::holding(held).await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = r1_on_beside_c1(STOCK_0603);
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    let (is_error, reply) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;

    assert!(is_error, "{reply:#}");
    assert_eq!(reply["error"]["kind"], "plan_blocked", "{reply:#}");
    let message = reply.to_string();
    assert!(
        message.contains("footprint 'R1'") && message.contains("newer KiCad"),
        "{reply:#}"
    );
    assert_eq!(served.sent("UpdateItems"), 0);
    assert_eq!(served.sent("EndCommit"), 1);
    assert!(reporter.captured().is_empty(), "{reply:#}");
}

#[tokio::test]
async fn sync_captures_a_copper_update_rejection_after_create() {
    let served = served_with_gnd_copper().await;
    let reporter = isolated_sync_reporter(&served);
    let netlist =
        r1_on_beside_c1("Resistor_SMD:R_0402").replace("(name \"GND\")", "(name \"NEW_NET\")");
    let (plan, acknowledged) = acknowledged_dry_run(&served, &netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["coverage"]["footprints_added"]["planned"], 1);
    assert_eq!(plan["coverage"]["footprints_updated"]["planned"], 1);
    assert!(!copper_moves(&plan).is_empty(), "{plan:#}");
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CopperUpdateRejected);
    let (is_error, reply) = apply_acknowledged(&served, &netlist, &plan, &acknowledged).await;

    assert!(is_error, "{reply:#}");
    assert_eq!(reply["error"]["kind"], "ipc_outcome_unknown");
    assert_eq!(reply["outcome"]["status"], "uncertain");
    assert_eq!(reply["update_started"], true);
    assert_eq!(reply["outcome"]["retry"]["safe"], false);
    assert_eq!(reply["outcome"]["retry"]["scope"], "inspect_target");
    let reason = reply["error"]["reason"].as_str().unwrap();
    assert!(reason.contains(UPDATE_REJECTION_DIAGNOSTIC), "{reply:#}");
    assert_eq!(served.sent("CreateItems"), 1);
    assert_eq!(served.sent("UpdateItems"), 2);
    assert_captured_uncertainty(&reporter, &reply);
}

#[tokio::test]
async fn sync_captures_started_create_and_delete_command_rejections() {
    let netlist = r1_on_beside_c1(STOCK_0603);
    let deleting = json!({"delete_footprints_without_symbols": true});
    for command in ["CreateItems", "DeleteItems"] {
        let served = ServedSync::holding(held_with_footprints_without_symbols(false)).await;
        let reporter = isolated_sync_reporter(&served);
        let (_, plan) = served.sync(&netlist, deleting.clone()).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        assert_eq!(plan["coverage"]["footprints_added"]["planned"], 1);
        assert_eq!(plan["coverage"]["footprints_deleted"]["planned"], 1);
        *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CommandRejected(command));
        let (is_error, reply) = served
            .sync(
                &netlist,
                json!({
                    "dry_run": false,
                    "expected_plan_revision": plan["plan_revision"],
                    "delete_footprints_without_symbols": true,
                }),
            )
            .await;

        assert!(is_error, "{reply:#}");
        assert_eq!(reply["error"]["kind"], "ipc_outcome_unknown");
        assert_eq!(reply["outcome"]["status"], "uncertain");
        assert_eq!(reply["update_started"], true);
        assert_eq!(reply["outcome"]["retry"]["safe"], false);
        assert_eq!(reply["outcome"]["retry"]["scope"], "inspect_target");
        let reason = reply["error"]["reason"].as_str().unwrap();
        assert!(reason.contains("test rejected command"), "{reply:#}");
        assert_eq!(served.sent("BeginCommit"), 1);
        assert_eq!(served.sent("CreateItems"), 1);
        assert_eq!(
            served.sent("DeleteItems"),
            usize::from(command == "DeleteItems")
        );
        assert_eq!(served.sent("EndCommit"), 1);
        assert_captured_uncertainty(&reporter, &reply);
    }
}

#[tokio::test]
async fn sync_refuses_an_unverified_preservation_snapshot_before_writing() {
    for (fault, detail) in [
        (
            SyncReplyFault::PreCommitSnapshot,
            "unexpected SaveDocumentToString response type",
        ),
        (
            SyncReplyFault::CommandMissingPayload("SaveDocumentToString"),
            "no SaveDocumentToString response payload",
        ),
        (
            SyncReplyFault::CommandMissingStatus("SaveDocumentToString"),
            "response is missing its status",
        ),
    ] {
        let served = ServedSync::holding(HeldBoard {
            footprints: vec![schematic_backed_resistor()],
            zones: Vec::new(),
            nets: vec!["VCC", "GND"],
        })
        .await;
        let before = std::fs::read(&served.board).unwrap();
        let netlist = r1_on(STOCK_0603);
        let plan = served.dry_run(&netlist).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        let reporter = isolated_sync_reporter(&served);
        *served.reply_fault.lock().unwrap() = Some(fault);
        let (is_error, refused) = served
            .sync(
                &netlist,
                json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
            )
            .await;

        assert!(is_error, "{refused:#}");
        assert_eq!(refused["status"], "conflict", "{refused:#}");
        assert!(refused.get("error").is_none(), "{refused:#}");
        assert_eq!(refused["outcome"]["status"], "failed");
        assert_eq!(refused["outcome"]["retry"]["scope"], "whole_request");
        assert_eq!(
            refused["diagnostics"][0]["code"],
            "board_snapshot_unavailable"
        );
        let reason = refused["diagnostics"][0]["message"].as_str().unwrap();
        assert!(reason.contains(detail), "{refused:#}");
        assert!(!reason.contains("Do not retry"), "{refused:#}");
        assert_eq!(served.sent("BeginCommit"), 0);
        assert_eq!(served.sent("UpdateItems"), 0);
        assert_eq!(std::fs::read(&served.board).unwrap(), before);
        assert_captured_handler_error(&reporter);
    }
}

#[tokio::test]
async fn sync_reports_malformed_preservation_snapshot_text_before_writing() {
    let served = ServedSync::holding(held_with_footprints_without_symbols(false)).await;
    let reporter = isolated_sync_reporter(&served);
    let before = std::fs::read(&served.board).unwrap();
    served.hold_board_text("(kicad_pcb (footprint");
    let (is_error, reply) = served.dry_run_result(&r1_on(STOCK_0603)).await;

    assert!(is_error, "{reply:#}");
    assert_eq!(reply["status"], "conflict");
    assert_eq!(reply["outcome"]["status"], "failed");
    assert_eq!(
        reply["diagnostics"][0]["code"],
        "footprint_children_not_carried"
    );
    assert!(
        reply["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("what an update of R1 would drop is unknown"),
        "{reply:#}"
    );
    assert_eq!(served.sent("SaveDocumentToString"), 1);
    assert_eq!(served.sent("BeginCommit"), 0);
    assert_eq!(served.sent("UpdateItems"), 0);
    assert_eq!(std::fs::read(&served.board).unwrap(), before);
    assert_captured_handler_error(&reporter);
}

#[tokio::test]
async fn sync_reports_an_uncertain_board_snapshot_read_as_a_no_write_failure() {
    assert_no_write_planning_failure("GetNets").await;
}

#[tokio::test]
async fn sync_reports_an_uncertain_board_binding_read_as_a_no_write_failure() {
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    *served.reply_fault.lock().unwrap() =
        Some(SyncReplyFault::CommandMissingStatus("GetOpenDocuments"));
    let (is_error, reply) = served.dry_run_result(&additions(1)).await;
    assert!(is_error, "{reply:#}");
    assert_eq!(reply["status"], "conflict");
    assert_eq!(reply["outcome"]["status"], "failed");
    assert_eq!(reply["outcome"]["retry"]["scope"], "whole_request");
    let reason = reply["diagnostics"][0]["message"].as_str().unwrap();
    assert!(reason.contains("identify the open board"), "{reply:#}");
    assert!(reason.contains("missing its status"), "{reply:#}");
    assert!(
        !reason.contains("Do not retry") && !reason.contains("Do not repeat"),
        "{reply:#}"
    );
    assert_eq!(served.sent("GetOpenDocuments"), 1);
    assert_eq!(served.sent("BeginCommit"), 0);
    assert_eq!(served.sent("CreateItems"), 0);
    assert_captured_handler_error(&reporter);
}

#[tokio::test]
async fn sync_preserves_distinct_planning_diagnostics_for_capture() {
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = additions(1);
    for command in ["GetNets", "GetOpenDocuments", "GetNets"] {
        *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CommandMissingStatus(command));
        let (is_error, reply) = served.dry_run_result(&netlist).await;
        assert!(is_error, "{reply:#}");
        assert_eq!(reply["outcome"]["status"], "failed");
        assert!(reply.get("error").is_none(), "{reply:#}");
    }

    let reports = reporter.captured();
    assert_eq!(reports.len(), 3, "{reports:#?}");
    assert_eq!(reports[0], reports[2]);
    assert_ne!(reports[0], reports[1]);
    assert!(reports.iter().all(|report| {
        report.tool == "update_pcb_from_schematic"
            && report.error_kind == "handler_error"
            && report.message != "tool returned an error"
    }));
    assert_eq!(served.sent("BeginCommit"), 0);
}

#[tokio::test]
async fn sync_reports_an_uncertain_enabled_layers_read_as_a_no_write_failure() {
    assert_no_write_planning_failure("GetBoardEnabledLayers").await;
}

/// A point the item read does not list refuses its update as a footprint's
/// group does: the same expected refusal, before any write, reported to no
/// one (#1195).
#[tokio::test]
async fn a_point_the_item_read_does_not_list_is_refused_as_a_group_is() {
    let mut replies = Vec::new();
    for (served, because) in [
        (
            served_point_owner(7, false, "1k", "/Power/").await,
            "R1 owns 1 point (KiCad's item read lists 0 points where the board KiCad wrote \
             has 1; run the dry run again), which KiCad drops",
        ),
        (served_r1(OWNS_ALL_THREE, "1k").await, REFUSED_FOR),
    ] {
        let reporter = isolated_sync_reporter(&served);
        let (is_error, plan) = served.dry_run_result(&r1_at_10k_without_units()).await;
        assert_refused(&plan, because);
        assert_eq!(served.sent("BeginCommit"), 0);
        assert!(reporter.captured().is_empty(), "{plan:#}");
        replies.push((
            is_error,
            plan["status"].clone(),
            plan["outcome"]["status"].clone(),
            plan["outcome"]["retry"].clone(),
        ));
    }
    assert_eq!(replies[0], replies[1]);
}

/// The version read an update of a footprint that owns a point needs
/// (#1195) fails as the sync's other planning reads do: before any write,
/// and reported.
#[tokio::test]
async fn sync_reports_a_failed_version_read_for_a_point_as_a_no_write_failure() {
    let served = served_point_owner(7, true, "1k", "/Power/").await;
    let reporter = isolated_sync_reporter(&served);
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CommandMissingStatus("GetVersion"));

    let (is_error, reply) = served.dry_run_result(&r1_at_10k_without_units()).await;

    assert!(is_error, "{reply:#}");
    assert_eq!(reply["status"], "conflict");
    assert_eq!(reply["outcome"]["status"], "failed");
    assert_eq!(reply["outcome"]["retry"]["scope"], "whole_request");
    let reason = reply["diagnostics"][0]["message"].as_str().unwrap();
    assert!(
        reason.contains("GetVersion") && reason.contains("missing its status"),
        "{reply:#}"
    );
    assert_eq!(served.sent("GetVersion"), 1);
    assert_eq!(served.sent("BeginCommit"), 0);
    assert_captured_handler_error(&reporter);
}

async fn assert_no_write_planning_failure(command: &'static str) {
    let served = ServedSync::holding(held_with_footprints_without_symbols(false)).await;
    let reporter = isolated_sync_reporter(&served);
    let before = std::fs::read(&served.board).unwrap();
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CommandMissingStatus(command));
    let (is_error, reply) = served.dry_run_result(&r1_on(STOCK_0603)).await;
    assert!(is_error, "{reply:#}");
    assert_eq!(reply["status"], "conflict");
    assert!(reply.get("error").is_none(), "{reply:#}");
    assert_eq!(reply["outcome"]["status"], "failed");
    assert_eq!(reply["outcome"]["retry"]["scope"], "whole_request");
    let reason = reply["diagnostics"][0]["message"].as_str().unwrap();
    assert!(
        reason.contains(command) && reason.contains("missing its status"),
        "{reply:#}"
    );
    assert!(
        !reason.contains("Do not retry") && !reason.contains("Do not repeat"),
        "{reply:#}"
    );
    assert!(!reason.starts_with('{'), "{reply:#}");
    assert_eq!(served.sent(command), 1);
    assert_eq!(served.sent("BeginCommit"), 0);
    assert_eq!(served.sent("UpdateItems"), 0);
    assert_eq!(std::fs::read(&served.board).unwrap(), before);
    assert_captured_handler_error(&reporter);
}

#[tokio::test]
async fn sync_captures_a_create_reply_without_a_payload() {
    let served = ServedSync::holding(held_with_footprints_without_symbols(false)).await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = r1_on_beside_c1(STOCK_0603);
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["coverage"]["footprints_updated"]["planned"], 1);
    *served.reply_fault.lock().unwrap() =
        Some(SyncReplyFault::CommandMissingPayload("CreateItems"));
    let (is_error, reply) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(is_error, "{reply:#}");
    assert_eq!(reply["error"]["kind"], "ipc_outcome_unknown");
    assert!(
        reply["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("no CreateItems response payload")
    );
    assert_eq!(reply["outcome"]["status"], "uncertain");
    assert_eq!(reply["update_started"], true);
    assert_eq!(reply["outcome"]["retry"]["safe"], false);
    assert_eq!(reply["outcome"]["retry"]["scope"], "inspect_target");
    assert_eq!(served.sent("CreateItems"), 1);
    assert_eq!(served.sent("UpdateItems"), 0);
    assert_captured_uncertainty(&reporter, &reply);
}

#[tokio::test]
async fn sync_capture_policy_does_not_leak_into_the_next_tool_call() {
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = additions(1);
    let plan = served.dry_run(&netlist).await;
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::BeginWrongReplyType);
    let (_, sync_reply) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert_captured_uncertainty(&reporter, &sync_reply);

    let board_info = |board, source| {
        json!({
            "jsonrpc": "2.0", "id": 790, "method": "tools/call",
            "params": {"name": "get_board_info", "arguments": {"board": board, "board_source": source}}
        })
    };
    *served.reply_fault.lock().unwrap() =
        Some(SyncReplyFault::CommandMissingStatus("GetTitleBlockInfo"));
    let result = served
        .handler
        .handle_message(board_info(&served.board, "live"))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(result["isError"], true, "{result:#}");
    let body: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown");
    assert_captured_uncertainty(&reporter, &sync_reply);

    let absent = served.board.with_file_name("absent.kicad_pcb");
    let result = served
        .handler
        .handle_message(board_info(&absent, "saved"))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(result["isError"], true, "{result:#}");
    let body: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["error"]["kind"], "handler_error");
    let reports = reporter.captured();
    assert_eq!(reports.len(), 2);
    assert!(
        reports
            .iter()
            .any(|report| report.tool == "get_board_info" && report.error_kind == "handler_error")
    );
}

#[tokio::test]
async fn sync_requires_a_fresh_plan_after_recovering_a_late_create() {
    let served = ServedSync::new().await;
    let netlist = additions(1);
    let before = std::fs::read(&served.board).unwrap();
    let plan = served.dry_run(&netlist).await;
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::LateCreate);
    served
        .kicad
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .make_reply_late("CreateItems", 0);
    let (is_error, body) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;

    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "ipc_batch_recovered");
    assert_eq!(body["recovery"]["mutation_outcome"], "unchanged");
    assert_eq!(body["outcome"]["status"], "failed");
    assert_eq!(body["outcome"]["completed"], 0);
    assert_eq!(body["outcome"]["retry"]["safe"], false);
    assert!(
        body["recovery"]["retry_prerequisites"][0]
            .as_str()
            .unwrap()
            .contains("fresh dry run")
    );
    assert!(served.sent_footprints().is_empty());
    assert_eq!(std::fs::read(&served.board).unwrap(), before);
    let after = served.dry_run(&netlist).await;
    assert_eq!(after["status"], "ready");
    assert_eq!(after["changes"], plan["changes"]);
    assert_eq!(served.sent("CreateItems"), 1);
    assert_eq!(served.sent("EndCommit"), 1);
}

#[tokio::test]
async fn sync_reports_a_footprint_whose_link_or_pad_net_did_not_land() {
    let netlist = additions(1);
    for (readback, detail) in [
        (Readback::WithoutSymbolPath, "schematic link"),
        (Readback::WithoutFirstPadNet, "pad nets"),
    ] {
        let served = ServedSync::reading_back(readback).await;
        let applied = served.apply(&netlist).await;
        assert_eq!(applied["status"], "applied");
        let diagnostics = applied["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{applied:#}");
        assert_eq!(diagnostics[0]["code"], "board_readback_differs");
        assert!(diagnostics[0]["message"].as_str().unwrap().contains(detail));
        assert_eq!(applied["outcome"]["status"], "partial");
        assert_eq!(applied["outcome"]["retry"]["scope"], "inspect_target");
        assert_eq!(served.sent("EndCommit"), 1);
    }
}

#[tokio::test]
async fn a_dry_run_lists_the_first_limit_changes_and_counts_them_all() {
    let served = ServedSync::new().await;

    let (is_error, plan) = served
        .sync(&additions(3), serde_json::json!({ "limit": 1 }))
        .await;

    assert!(!is_error, "{plan:#}");
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["changes_count"], 3, "{plan:#}");
    assert_eq!(plan["changes_shown"], 1);
    assert_eq!(plan["changes_truncated"], true);
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["reference"], "C1");
    assert_eq!(plan["coverage"]["footprints_added"]["planned"], 3);
}

/// The input schema takes an integral `1.0` as an integer, so the limit
/// does too.
#[tokio::test]
async fn an_integral_float_limit_is_the_limit() {
    let served = ServedSync::new().await;

    let (is_error, plan) = served
        .sync(&additions(3), serde_json::json!({ "limit": 1.0 }))
        .await;

    assert!(!is_error, "{plan:#}");
    assert_eq!(plan["changes_shown"], 1, "{plan:#}");
    assert_eq!(plan["changes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn fifty_changes_are_listed_when_no_limit_is_named() {
    let served = ServedSync::new().await;

    let plan = served.dry_run(&additions(51)).await;

    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(plan["changes_count"], 51);
    assert_eq!(plan["changes_shown"], 50);
    assert_eq!(plan["changes_truncated"], true);
    assert_eq!(plan["changes"].as_array().unwrap().len(), 50);
}

/// `json!` sorted the keys, so `status` and `plan_revision` came after
/// every change, past where a client cuts a long response.
#[tokio::test]
async fn the_verdict_and_plan_revision_come_before_the_changes() {
    let served = ServedSync::new().await;

    let (_, text) = served.sync_text(&additions(3), serde_json::json!({})).await;

    assert!(
        text.starts_with(r#"{"status":"ready","plan_revision":""#),
        "{text}"
    );
    let changes = text.find(r#""changes":["#).expect("changes");
    for key in [
        "outcome",
        "coverage",
        "changes_count",
        "changes_shown",
        "changes_truncated",
        "staging",
        "undo",
        "diagnostics",
        "unassigned_footprints",
    ] {
        let at = text
            .find(&format!("\"{key}\":"))
            .unwrap_or_else(|| panic!("no {key}: {text}"));
        assert!(at < changes, "{key} comes after the changes: {text}");
    }
}

#[tokio::test]
async fn the_output_file_holds_the_whole_response() {
    let served = ServedSync::new().await;
    let out = tempfile::tempdir().unwrap();
    // A directory that does not exist yet, as `run_drc` creates.
    let output = out.path().join("plans").join("sync.json");

    let (is_error, plan) = served
        .sync(
            &additions(3),
            serde_json::json!({ "limit": 1, "output": output.to_string_lossy() }),
        )
        .await;

    assert!(!is_error, "{plan:#}");
    assert_eq!(plan["changes_shown"], 1, "{plan:#}");
    let whole: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&output).unwrap()).unwrap();
    assert_eq!(whole["status"], plan["status"]);
    assert_eq!(whole["plan_revision"], plan["plan_revision"]);
    assert_eq!(whole["coverage"], plan["coverage"]);
    assert_eq!(
        (
            &whole["changes_count"],
            &whole["changes_shown"],
            &whole["changes_truncated"]
        ),
        (
            &serde_json::json!(3),
            &serde_json::json!(3),
            &serde_json::json!(false)
        )
    );
    let references = whole["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| change["reference"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(references, ["C1", "C2", "C3"]);
}

/// The bound is the response's only: the revision hashes the whole plan
/// and the apply sends all of it, and its file lists all of it.
#[tokio::test]
async fn reliability_contract_sync_preserves_bounded_and_full_apply_responses() {
    let served = ServedSync::new().await;
    let netlist = additions(3);
    let out = tempfile::tempdir().unwrap();
    let output = out.path().join("applied.json");

    let unbounded = served.dry_run(&netlist).await;
    let (_, bounded) = served
        .sync(&netlist, serde_json::json!({ "limit": 0 }))
        .await;
    assert_eq!(bounded["changes"], serde_json::json!([]), "{bounded:#}");
    assert_eq!(bounded["changes_count"], 3);
    assert_eq!(bounded["plan_revision"], unbounded["plan_revision"]);

    let (is_error, applied) = served
        .sync(
            &netlist,
            serde_json::json!({
                "dry_run": false,
                "expected_plan_revision": bounded["plan_revision"],
                "limit": 0,
                "output": output.to_string_lossy(),
            }),
        )
        .await;

    assert!(!is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(applied["coverage"]["footprints_added"]["applied"], 3);
    assert_eq!(applied["outcome"]["status"], "complete");
    assert_eq!(
        applied["outcome"]["target"].as_str(),
        Some(served.board.to_string_lossy().as_ref())
    );
    assert_eq!(applied["outcome"]["source"], SYNC_LIVE_SOURCE);
    assert_eq!(applied["outcome"]["completed"], 3);
    assert_eq!(applied["changes"], serde_json::json!([]));
    assert_eq!(applied["changes_count"], 3);
    assert_eq!(served.sent_footprints().len(), 3);
    let whole: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&output).unwrap()).unwrap();
    assert_eq!(whole["status"], "applied", "{whole:#}");
    assert_eq!(whole["outcome"], applied["outcome"]);
    assert_eq!(whole["changes"].as_array().unwrap().len(), 3);
}

/// An output that would replace the board, its project or custom-rules file
/// or a schematic of the saved hierarchy, or that cannot be a file, is
/// refused before the board is read, as `run_drc` refuses its report path.
#[tokio::test]
async fn an_output_over_the_board_a_schematic_or_a_file_is_refused_first() {
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    // A root with one sheet, so a sheet below the root is a source too.
    std::fs::write(
        &served.schematic,
        include_bytes!("../../../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch"),
    )
    .unwrap();
    let sheet = served
        .schematic
        .with_file_name("single_pin_nets_child.kicad_sch");
    std::fs::write(
        &sheet,
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/single_pin_nets_child.kicad_sch"
        ),
    )
    .unwrap();
    let project = served.board.with_extension("kicad_pro");
    let rules = served.board.with_extension("kicad_dru");
    for path in [&project, &rules] {
        std::fs::write(path, "source sentinel").unwrap();
    }
    let sources = [
        served.board.clone(),
        served.schematic.clone(),
        sheet,
        project,
        rules,
    ];
    let before = sources.clone().map(|path| std::fs::read(path).unwrap());
    let out = tempfile::tempdir().unwrap();
    let blocker = out.path().join("blocker");
    std::fs::write(&blocker, "a file, not a directory").unwrap();
    let netlist = additions(1);

    // The hierarchy check refuses the board, its sheets and unusable paths;
    // the board's project and custom-rules files are refused as `run_drc`
    // refuses them.
    let cases = sources[..3]
        .iter()
        .cloned()
        .chain([out.path().to_path_buf(), blocker.join("sync.json")])
        .map(|output| (output, "destination aliases"))
        .chain(
            sources[3..]
                .iter()
                .map(|output| (output.clone(), "destination overlaps")),
        );
    for (output, diagnostic) in cases {
        for mut extra in [
            serde_json::json!({}),
            serde_json::json!({ "dry_run": false, "expected_plan_revision": "any" }),
        ] {
            extra["output"] = serde_json::json!(output.to_string_lossy());
            let (is_error, refused) = served.sync(&netlist, extra).await;

            assert!(is_error, "{}: {refused:#}", output.display());
            assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
            assert_eq!(refused["error"]["field"], "output", "{refused:#}");
            let reason = refused["error"]["reason"].as_str().unwrap();
            assert!(reason.starts_with(diagnostic), "{reason}");
            assert_eq!(refused["outcome"]["status"], "failed");
            assert_eq!(refused["outcome"]["completed"], 0);
            assert_eq!(refused["outcome"]["retry"]["scope"], "whole_request");
        }
    }
    assert!(served.commands.lock().unwrap().is_empty());
    assert_eq!(sources.map(|path| std::fs::read(path).unwrap()), before);
    assert!(reporter.captured().is_empty());
}

/// A folder that takes no file is refused before the commit, not after it.
#[cfg(unix)]
#[tokio::test]
async fn an_output_in_a_folder_that_takes_no_file_is_refused_before_the_commit() {
    use std::os::unix::fs::PermissionsExt;
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    let netlist = additions(1);
    let plan = served.dry_run(&netlist).await;
    let out = tempfile::tempdir().unwrap();
    let mode = |mode| {
        std::fs::set_permissions(out.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let output = out.path().join("sync.json");
    let apply = json!({
        "dry_run": false,
        "expected_plan_revision": plan["plan_revision"],
        "output": output
    });
    // A folder that cannot be searched, and one that takes no file.
    for denied in [0o000, 0o555] {
        mode(denied);
        // Root writes to a folder whatever its permission bits say.
        if std::fs::write(&output, "").is_ok() {
            return;
        }
        for extra in [json!({ "output": output }), apply.clone()] {
            let (is_error, refused) = served.sync(&netlist, extra).await;
            assert!(is_error, "{refused:#}");
            assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
            assert_eq!(refused["error"]["field"], "output");
            let reason = refused["error"]["reason"].as_str().unwrap();
            assert!(
                reason.ends_with("Nothing was planned or applied."),
                "{reason}"
            );
            assert_eq!(refused["outcome"]["status"], "failed");
        }
    }
    mode(0o755);
    assert_eq!(served.sent("BeginCommit"), 0);
    assert!(reporter.captured().is_empty());
}

/// A destination that cannot be inspected is an unexpected failure,
/// reported with its cause and captured, and nothing is planned or applied.
#[cfg(unix)]
#[tokio::test]
async fn an_output_that_cannot_be_inspected_remains_reportable() {
    let served = ServedSync::new().await;
    let reporter = isolated_sync_reporter(&served);
    let out = tempfile::tempdir().unwrap();
    // A link to itself cannot be resolved.
    let parent = out.path().join("loop");
    std::os::unix::fs::symlink(&parent, &parent).unwrap();
    let output = parent.join("sync.json");
    let error = output.canonicalize().unwrap_err();
    let (is_error, failed) = served
        .sync(&additions(1), json!({ "output": output }))
        .await;
    assert!(is_error, "{failed:#}");
    assert_eq!(failed["error"]["kind"], "handler_error", "{failed:#}");
    let reason = failed["error"]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("could not resolve report destination"),
        "{reason}"
    );
    assert!(reason.contains(&error.to_string()), "{reason}");
    assert_eq!(failed["outcome"]["status"], "failed");
    assert_eq!(failed["outcome"]["completed"], 0);
    assert!(served.commands.lock().unwrap().is_empty());
    assert_eq!(reporter.captured().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn reliability_contract_sync_output_failure_does_not_repeat_the_committed_board_write() {
    let served = ServedSync::new().await;
    let netlist = additions(1);
    let out = tempfile::tempdir().unwrap();
    // The path resolves at preflight, but the writer's sibling scratch file
    // takes a name longer than the filesystem allows.
    let output = out.path().join("x".repeat(250));
    let plan = served.dry_run(&netlist).await;
    let (is_error, applied) = served
        .sync(
            &netlist,
            json!({
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"],
                "output": output
            }),
        )
        .await;
    assert!(is_error, "{applied:#}");
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["coverage"]["footprints_added"]["applied"], 1);
    assert_eq!(applied["diagnostics"][0]["code"], "output_not_written");
    assert_eq!(applied["outcome"]["status"], "partial");
    assert_eq!(applied["outcome"]["requested"], 3);
    assert_eq!(applied["outcome"]["completed"], 2);
    assert_eq!(applied["outcome"]["retry"]["scope"], "inspect_target");
    assert_eq!(served.dry_run(&netlist).await["status"], "noop");
    assert_eq!(served.sent("BeginCommit"), 1);
    assert_eq!(served.sent("CreateItems"), 1);
    assert!(!output.exists());
}

/// A write that fails after the check, as on a full disk or a permission
/// change, is answered as `run_drc` answers a report it could not write:
/// with nothing applied the call fails and can be repeated; after an
/// apply it fails carrying the applied response.
#[test]
fn an_output_that_cannot_be_written_fails_the_call_and_keeps_an_applied_response() {
    let plan = plan_adding(vec![planned_add("C1", STOCK_0603, &["1", "2"])]);
    let out = tempfile::tempdir().unwrap();
    let blocker = out.path().join("blocker");
    std::fs::write(&blocker, "a file, not a directory").unwrap();
    let output = blocker.join("sync.json");
    let options = ResponseOptions {
        output: Some(output.clone()),
        ..ResponseOptions::default()
    };
    let body = |result: &CallToolResult| -> serde_json::Value {
        match &result.content[0] {
            ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
            _ => panic!("sync response was not JSON text"),
        }
    };
    let path = output.display().to_string();

    let board = Path::new("test.kicad_pcb");
    let dry_run = sync_response(&plan, "ready", 1, &options, board, SyncExecution::Preview);
    assert!(dry_run.is_error);
    let refused = body(&dry_run);
    assert_eq!(refused["error"]["kind"], "handler_error", "{refused:#}");
    let reason = refused["error"]["reason"].as_str().unwrap();
    assert!(reason.contains(&path), "{reason}");

    let applied = applied_response(&plan, 1, &options, board, false, false, false);
    assert!(applied.is_error);
    let applied = body(&applied);
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(applied["outcome"]["status"], "partial");
    assert_eq!(applied["outcome"]["completed"], 2);
    assert_eq!(applied["changes_count"], 1);
    assert_eq!(applied["coverage"]["conflicts"]["planned"], 0);
    let diagnostics = applied["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{applied:#}");
    assert_eq!(diagnostics[0]["code"], "output_not_written");
    let message = diagnostics[0]["message"].as_str().unwrap();
    assert!(message.contains(&path), "{message}");
    assert!(
        message.contains("do not apply this plan again"),
        "{message}"
    );
    assert!(!output.exists());
}

/// Refused by the input schema, before the handler runs: an empty
/// `output` would otherwise reach the writer and fail there instead.
#[tokio::test]
async fn a_negative_limit_or_an_empty_output_is_refused_by_the_schema() {
    let served = ServedSync::new().await;

    for (field, extra) in [
        ("limit", serde_json::json!({ "limit": -1 })),
        ("output", serde_json::json!({ "output": "" })),
    ] {
        let (is_error, refused) = served.sync(&additions(1), extra).await;

        assert!(is_error, "{refused:#}");
        assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
        assert_eq!(refused["error"]["field"], field, "{refused:#}");
    }
    assert!(served.sent_footprints().is_empty());
}

/// A capture sink with one synthetic report in it, so a
/// refusal that files nothing is told apart from a sink that captures
/// nothing.
fn capturing_sync_reporter(served: &ServedSync) -> Arc<RecordingCaptureSink> {
    let reporter = isolated_sync_reporter(served);
    reporter.capture_tool_error(
        served.handler.context(),
        "capture_control",
        "handler_error",
        "synthetic positive control",
        &[],
    );
    assert_eq!(reporter.captured().len(), 1);
    reporter
}

fn assert_no_new_report(reporter: &RecordingCaptureSink, reply: &serde_json::Value) {
    let reports = reporter.captured();
    assert_eq!(reports.len(), 1, "the refusal added a report: {reply:#}");
    assert_eq!(reports[0].tool, "capture_control");
}

/// KiCad answering `AS_BUSY` to the update inside the commit, then
/// acknowledging the drop, keeps nothing of the sync: refused as
/// `plan_blocked`, not reported, and the plan the caller holds stays current
/// (#1282).
#[tokio::test]
async fn a_busy_update_with_an_acknowledged_drop_is_refused_without_a_report() {
    let netlist = r1_on(STOCK_0603);
    let served = ServedSync::holding(held_with_footprints_without_symbols(false)).await;
    let reporter = capturing_sync_reporter(&served);
    let plan = served.dry_run(&netlist).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::UpdateRejected {
        status: ApiStatusCode::AsBusy,
        wrong_create_reply_type: false,
    });
    let (is_error, refused) = served
        .sync(
            &netlist,
            json!({"dry_run": false, "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;

    assert!(is_error, "{refused:#}");
    assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused:#}");
    assert_eq!(refused["error"]["operation"], "update_pcb_from_schematic");
    let message = refused["diagnostics"][0]["message"].as_str().unwrap();
    assert!(
        message.starts_with("KiCad is busy (AS_BUSY), so the sync was not applied: ")
            && message.ends_with("Finish the dialog, tool or zone fill that holds it, then retry."),
        "{refused:#}"
    );
    assert_eq!(refused["recovery"]["mutation_outcome"], "none");
    assert_eq!(refused["recovery"]["evidence"]["status"], "AS_BUSY");
    assert_eq!(refused["outcome"]["status"], "failed");
    assert_eq!(served.sent("UpdateItems"), 1);
    assert_no_new_report(&reporter, &refused);
    *served.reply_fault.lock().unwrap() = None;
    let again = served.dry_run(&netlist).await;
    assert_eq!(again["plan_revision"], plan["plan_revision"]);
}

/// KiCad answering that it cannot take requests before any edit is a
/// refusal with its kind, and is not reported (#1062): `AS_BUSY` to a
/// planning read, whether the sync's snapshot read returns it early or a
/// later read propagates it, and to `BeginCommit`; `AS_NOT_READY` to the
/// board binding.
#[tokio::test]
async fn sync_refuses_an_unready_kicad_before_any_edit_without_a_report() {
    use ApiStatusCode::{AsBusy, AsNotReady};
    let netlist = additions(1);
    let moving = netlist_moving_off("GND");
    for (command, status, apply, pad_copper) in [
        ("GetItems", AsBusy, false, false),
        ("GetConnectedItems", AsBusy, false, false),
        // #1249: the copper connected to a reassigned pad, with no zone to
        // read before it.
        ("GetConnectedItems", AsBusy, false, true),
        ("BeginCommit", AsBusy, true, false),
        ("GetOpenDocuments", AsNotReady, false, false),
    ] {
        let served = if pad_copper {
            let served = ServedSync::holding(HeldBoard {
                footprints: vec![schematic_backed_resistor()],
                zones: Vec::new(),
                nets: vec!["VCC", "GND"],
            })
            .await;
            let mut track =
                copperpour_ipc::builders::build_track("GND", 1, "F.Cu", 0.25, 1.0, 1.0, 2.0, 1.0);
            track.id = Some(copperpour_ipc::proto::kiapi::common::types::Kiid {
                value: "track-gnd".to_string(),
            });
            *served.tracks.lock().unwrap() = vec![copperpour_ipc::builders::pack_any(
                &track,
                "kiapi.board.types.Track",
            )];
            served
        } else if command == "GetConnectedItems" {
            served_with_gnd_copper().await
        } else {
            ServedSync::new().await
        };
        let reporter = capturing_sync_reporter(&served);
        let before = std::fs::read(&served.board).unwrap();
        let mut request = json!({});
        let netlist = if command == "GetConnectedItems" {
            let routed = served.dry_run(&moving).await;
            request["acknowledged_net_changes"] = acknowledging_each(&routed);
            moving.as_str()
        } else {
            netlist.as_str()
        };
        if apply {
            let plan = served.dry_run(netlist).await;
            assert_eq!(plan["status"], "ready", "{plan:#}");
            request["dry_run"] = json!(false);
            request["expected_plan_revision"] = plan["plan_revision"].clone();
        }
        *served.reply_fault.lock().unwrap() = Some(SyncReplyFault::CommandUnready(command, status));
        let (is_error, refused) = served.sync(netlist, request.clone()).await;

        assert!(is_error, "{command}: {refused:#}");
        assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused:#}");
        assert_eq!(refused["error"]["operation"], "update_pcb_from_schematic");
        let message = refused["diagnostics"][0]["message"].as_str().unwrap();
        assert_eq!(refused["error"]["reasons"], json!([message]));
        let (premise, name, advice) = if status == AsBusy {
            (
                "KiCad is busy",
                "AS_BUSY",
                "Finish the dialog, tool or zone fill that holds it, then retry.",
            )
        } else {
            (
                "KiCad is not ready",
                "AS_NOT_READY",
                "Wait until it has started, closing any startup dialog, then retry.",
            )
        };
        assert!(
            message.starts_with(premise) && message.contains(name) && message.ends_with(advice),
            "{refused:#}"
        );
        assert_eq!(
            message.starts_with(&format!(
                "{premise}, so the sync could not identify the open board: "
            )),
            command == "GetOpenDocuments",
            "{refused:#}"
        );
        assert_eq!(refused["recovery"]["mutation_outcome"], "none");
        assert_eq!(refused["recovery"]["evidence"]["status"], name);
        assert_eq!(refused["status"], "conflict");
        assert_eq!(refused["outcome"]["status"], "failed");
        assert_eq!(refused["outcome"]["retry"]["scope"], "whole_request");
        assert_eq!(served.sent(command), 1, "{command}");
        assert_eq!(served.sent("BeginCommit"), usize::from(apply));
        for edit in ["CreateItems", "UpdateItems", "DeleteItems", "EndCommit"] {
            assert_eq!(served.sent(edit), 0, "{command}: {edit}");
        }
        assert_eq!(std::fs::read(&served.board).unwrap(), before);
        assert_no_new_report(&reporter, &refused);
        if apply {
            // Nothing was applied: the plan the caller holds is still current.
            *served.reply_fault.lock().unwrap() = None;
            let again = served.dry_run(netlist).await;
            assert_eq!(again["plan_revision"], request["expected_plan_revision"]);
        }
    }
}

/// What the board gate refuses before the sync reads the board keeps the
/// gate's kind, and is not reported (#1062): KiCad never reached, KiCad
/// holding another board, and a board seen live whose KiCad is gone.
#[tokio::test]
async fn sync_keeps_the_kind_of_a_board_gate_refusal_without_a_report() {
    let netlist = additions(1);
    for case in ["never reached", "another board", "lost"] {
        let served = ServedSync::new().await;
        let reporter = capturing_sync_reporter(&served);
        let mut request = json!({});
        let other = served.board.with_file_name("other.kicad_pcb");
        match case {
            "never reached" => served.stop_kicad(),
            "another board" => {
                std::fs::copy(&served.board, &other).unwrap();
                request["board"] = json!(other.to_string_lossy());
            }
            _ => {
                assert_eq!(served.dry_run(&netlist).await["status"], "ready");
                served.stop_kicad();
            }
        }
        let before = std::fs::read(&served.board).unwrap();
        let (is_error, refused) = served.sync(&netlist, request).await;

        assert!(is_error, "{case}: {refused:#}");
        let message = refused["diagnostics"][0]["message"].as_str().unwrap();
        match case {
            "lost" => {
                assert_eq!(
                    refused["error"]["kind"], "unsafe_file_fallback",
                    "{refused:#}"
                );
                assert_eq!(refused["error"]["reason"], "board_previously_observed_live");
                assert!(
                    message.contains("Copperpour previously reached KiCad"),
                    "{message}"
                );
            }
            _ => {
                assert_eq!(
                    refused["error"]["kind"], "editor_unavailable",
                    "{refused:#}"
                );
                assert_eq!(refused["error"]["editor"], "pcb");
                let premise = refused["error"]["reason"].as_str().unwrap();
                assert!(message.starts_with(premise), "{refused:#}");
                assert!(message.contains("live-IPC-only"), "{message}");
                let observed = if case == "never reached" {
                    "KiCad IPC is unreachable."
                } else {
                    "KiCad is reachable but"
                };
                assert!(premise.starts_with(observed), "{refused:#}");
            }
        }
        assert_eq!(refused["status"], "conflict");
        assert_eq!(refused["diagnostics"][0]["code"], "preflight_conflict");
        assert_eq!(refused["outcome"]["status"], "failed");
        assert_eq!(refused["outcome"]["source"], "unresolved");
        assert_eq!(served.sent("BeginCommit"), 0);
        assert_eq!(std::fs::read(&served.board).unwrap(), before);
        if case == "another board" {
            assert_eq!(std::fs::read(&other).unwrap(), before);
        }
        assert_no_new_report(&reporter, &refused);
    }
}
