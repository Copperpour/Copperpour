use super::*;
use crate::test_support::MockIpcServer;
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use copperpour_ipc::proto::kiapi;

fn spawn_one_document_response(board: &std::path::Path) -> MockIpcServer {
    let board = board.display().to_string();
    MockIpcServer::spawn("one-document", move |request| {
        assert!(
            request
                .message
                .as_ref()
                .is_some_and(|message| message.type_url.ends_with("GetOpenDocuments"))
        );
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: None,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(board.clone()),
            ),
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![document],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )),
        }
    })
}

#[tokio::test]
async fn live_then_dead_blocks_a_file_fallback_and_preserves_the_board() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let server = spawn_one_document_response(&board);
    let ctx = ctx_talking_to(server.address().to_string());

    let observation = with_bound_board_ipc_classified(&ctx, &board, |_, _| Ok(()))
        .await
        .unwrap();
    assert!(matches!(observation, Ok(BoardBinding::Bound(()))));
    drop(server);

    let result = super::handle_add_mounting_hole(
        &json!({
            "board": board.to_string_lossy(),
            "x": 5.0,
            "y": 6.0,
            "reference": "H1"
        }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback")
    );
    let text = super::mounting_hole_tests::result_text(&result);
    assert!(
        text.contains("Copperpour previously reached KiCad"),
        "{text}"
    );
    assert!(text.contains("did not modify"), "{text}");
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

#[tokio::test]
async fn an_offline_board_never_observed_live_still_allows_file_mode() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let ctx = ctx_talking_to(String::new());

    let outcome = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
        .await
        .unwrap();

    assert!(matches!(outcome, BoardWrite::File(_)));
}

#[tokio::test]
async fn file_only_guard_refuses_the_exact_open_board() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let server = spawn_kicad_holding_board(&board, |_| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
        .await
        .unwrap()
        .expect("the exact open board must refuse file mutation");

    assert!(result.is_error);
    let text = super::mounting_hole_tests::result_text(&result);
    assert!(text.contains("test edit"), "{text}");
    assert!(text.contains("currently holds this board open"), "{text}");
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

#[tokio::test]
async fn file_only_guard_allows_a_different_open_board() {
    let dir = tempfile::tempdir().unwrap();
    let requested = super::mounting_hole_tests::blank_board(dir.path());
    let other = dir.path().join("other.kicad_pcb");
    std::fs::write(&other, "").unwrap();
    let server = spawn_kicad_holding_board(&other, |_| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let result = refuse_if_board_open_in_kicad(&ctx, &requested, "test edit")
        .await
        .unwrap();

    assert!(
        result.is_none(),
        "an unrelated open board must not block the file"
    );
}

#[tokio::test]
async fn file_only_guard_allows_an_unseen_board_when_ipc_is_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let ctx = ctx_talking_to(String::new());

    let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
        .await
        .unwrap();

    assert!(result.is_none());
}

#[tokio::test]
async fn file_only_guard_matches_an_equivalent_board_path() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let equivalent = board
        .parent()
        .unwrap()
        .join(".")
        .join(board.file_name().unwrap());
    let server = spawn_kicad_holding_board(&board, |_| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let result = refuse_if_board_open_in_kicad(&ctx, &equivalent, "test edit")
        .await
        .unwrap();

    assert!(
        result.is_some(),
        "equivalent path spelling must identify the open board"
    );
}

#[tokio::test]
async fn an_observed_board_does_not_taint_a_different_offline_board() {
    let dir = tempfile::tempdir().unwrap();
    let board_a = dir.path().join("a.kicad_pcb");
    let board_b = dir.path().join("b.kicad_pcb");
    std::fs::write(&board_a, "").unwrap();
    std::fs::write(&board_b, "").unwrap();
    let ctx = ctx_talking_to(String::new());
    ctx.board_session.observe_live(&board_a);

    let outcome = attempt_ipc_write(&ctx, &board_b, "test write", |_| Ok(()))
        .await
        .unwrap();

    assert!(matches!(outcome, BoardWrite::File(_)));
}

fn error_reason(result: &CallToolResult) -> String {
    let text = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text,
        other => panic!("expected text result, got {other:?}"),
    };
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    body["error"]["reason"]
        .as_str()
        .expect("structured refusal reason")
        .to_string()
}

#[tokio::test]
async fn any_exact_board_lock_refuses_both_offline_fallback_gates_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).unwrap();
    let ctx = ctx_talking_to(String::new());

    for body in [
        r#"{"username":"test","hostname":"host"}"#,
        r#"{"username":"former","hostname":"retired"}"#,
        "not parseable lock data",
    ] {
        std::fs::write(&lock, body).unwrap();
        let outcome = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
            .await
            .unwrap();
        let BoardWrite::Refused(result) = outcome else {
            panic!("an exact sibling lock must refuse file mode")
        };
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsafe_file_fallback")
        );
        assert_eq!(error_reason(&result), "kicad_lock_present");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    let guarded = refuse_if_board_open_in_kicad(&ctx, &board, "file-only test write")
        .await
        .unwrap()
        .expect("the file-only gate must honor the same exact lock");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&guarded).as_deref(),
        Some("unsafe_file_fallback")
    );
    assert_eq!(error_reason(&guarded), "kicad_lock_present");
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

#[tokio::test]
async fn a_lock_for_another_board_does_not_taint_the_requested_board() {
    let dir = tempfile::tempdir().unwrap();
    let requested = super::mounting_hole_tests::blank_board(dir.path());
    let other = dir.path().join("other.kicad_pcb");
    std::fs::write(&other, "(kicad_pcb)\n").unwrap();
    let other_lock = copperpour_sexp::writer::kicad_editor_lock_path(&other).unwrap();
    std::fs::write(other_lock, "locked").unwrap();
    let ctx = ctx_talking_to(String::new());

    let outcome = attempt_ipc_write(&ctx, &requested, "test write", |_| Ok(()))
        .await
        .unwrap();

    assert!(matches!(outcome, BoardWrite::File(_)));
    assert!(
        refuse_if_board_open_in_kicad(&ctx, &requested, "file-only test write")
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_uninspectable_exact_board_lock_fails_closed_with_distinct_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let observed = live_board::editor_lock_with(&board, |_| {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "mock access denied",
        ))
    });
    let result = board_lock_refusal_from(&board, observed).expect("inspection failure must refuse");

    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback")
    );
    assert_eq!(error_reason(&result), "kicad_lock_unreadable");
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

/// Windows resolves the lock path to `\\?\C:\…`. The refusal shows the
/// form a user can paste back (#673).
#[test]
fn a_lock_refusal_names_the_lock_without_the_verbatim_prefix() {
    let board = std::path::Path::new(r"C:\proj\board.kicad_pcb");
    let lock = std::path::PathBuf::from(r"\\?\C:\proj\~board.kicad_pcb.lck");
    let denied = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");

    for observed in [
        live_board::EditorLock::Present(lock.clone()),
        live_board::EditorLock::Unreadable(lock.clone(), denied()),
    ] {
        let result = board_lock_refusal_from(board, observed).expect("a lock refuses");
        let body: serde_json::Value =
            serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
        let message = body["message"].as_str().expect("a message");
        assert!(
            message.contains(r"'C:\proj\~board.kicad_pcb.lck'"),
            "{message}"
        );
        assert!(!message.contains(r"\\?\"), "{message}");
    }
}

/// The project lock is resolved the same way, so its refusal shows the
/// lock as a user can paste it back too (#673, #804).
#[test]
fn a_project_lock_refusal_names_the_lock_without_the_verbatim_prefix() {
    let project = std::path::Path::new(r"C:\proj\demo.kicad_pro");
    let lock = std::path::PathBuf::from(r"\\?\C:\proj\~demo.kicad_pro.lck");
    let denied = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");

    for observed in [
        live_board::EditorLock::Present(lock.clone()),
        live_board::EditorLock::Unreadable(lock.clone(), denied()),
    ] {
        let result = project_lock_refusal_from(project, "netclass change", observed)
            .expect("a lock refuses");
        let body: serde_json::Value =
            serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
        let message = body["message"].as_str().expect("a message");
        assert!(
            message.contains(r"'C:\proj\~demo.kicad_pro.lck'"),
            "{message}"
        );
        assert!(!message.contains(r"\\?\"), "{message}");
    }
}

/// A project lock that cannot be inspected refuses too, under its own
/// reason: its absence was not established (#804).
#[test]
fn an_uninspectable_project_lock_fails_closed_with_distinct_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("demo.kicad_pro");
    std::fs::write(&project, "{}").unwrap();
    let observed = live_board::project_lock_with(&project, |_| {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "mock access denied",
        ))
    });

    let result = project_lock_refusal_from(&project, "netclass change", observed)
        .expect("inspection failure must refuse");

    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback")
    );
    assert_eq!(error_reason(&result), "kicad_project_lock_unreadable");
    assert_eq!(std::fs::read(&project).unwrap(), b"{}");
}

/// Both refusals are correct, but `reason` is machine-readable and the
/// lock is the more specific evidence, so folding the observed-live and
/// transport-loss arms together must not change which one a client sees.
#[tokio::test]
async fn an_exact_board_lock_still_outranks_the_previously_live_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).expect("a lock path");
    std::fs::write(&lock, "someone@somewhere").unwrap();
    let ctx = ctx_talking_to(String::new());
    ctx.board_session.observe_live(&board);

    let write = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
        .await
        .unwrap();
    let BoardWrite::Refused(refusal) = write else {
        panic!("a locked, previously live board must refuse the file")
    };
    assert_eq!(error_reason(&refusal), "kicad_lock_present");

    let guard = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
        .await
        .unwrap()
        .expect("the file-only guard refuses too");
    assert_eq!(error_reason(&guard), "kicad_lock_present");
}

/// KiCad answering that it no longer holds the board is not a transport
/// loss, so a stale lock beside it is not the evidence — the observation
/// is.
#[tokio::test]
async fn a_board_kicad_reports_closed_names_the_observation_not_a_lock() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let elsewhere = dir.path().join("other.kicad_pcb");
    std::fs::write(&elsewhere, "").unwrap();
    let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).expect("a lock path");
    std::fs::write(&lock, "someone@somewhere").unwrap();
    let server = spawn_kicad_holding_board(&elsewhere, |_| None);
    let ctx = ctx_talking_to(server.address().to_string());
    ctx.board_session.observe_live(&board);

    let write = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
        .await
        .unwrap();
    let BoardWrite::Refused(refusal) = write else {
        panic!("a previously live board KiCad no longer holds must refuse")
    };
    assert_eq!(error_reason(&refusal), "board_previously_observed_live");
}

/// A KiCad that answers every command with `status` and so never names a
/// board: the project manager alone (`AS_UNHANDLED`), or a build without
/// the open-document command (`AS_UNIMPLEMENTED`).
fn spawn_kicad_serving_no_board(status: kiapi::common::ApiStatusCode) -> MockIpcServer {
    MockIpcServer::spawn("serving-no-board", move |request| {
        assert!(request.message.is_some(), "a command");
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: status as i32,
                error_message: format!("the double answers {}", status.as_str_name()),
            }),
            header: None,
            message: None,
        }
    })
}

/// The two answers `live_board::observe` reports as `Unserved`.
const SERVING_NO_BOARD: [kiapi::common::ApiStatusCode; 2] = [
    kiapi::common::ApiStatusCode::AsUnhandled,
    kiapi::common::ApiStatusCode::AsUnimplemented,
];

/// Pins today's mapping, not a decision. A mutating tool whose KiCad
/// serves no board refuses and leaves the file alone, exactly as it did
/// before #656 gave those answers a name. Whether an editor proven absent
/// should permit the file edit is #577's question; this test exists so
/// that answer shows up as a changed test rather than a silent one.
#[tokio::test]
async fn a_mutating_tool_refuses_when_kicad_serves_no_board() {
    for status in SERVING_NO_BOARD {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = spawn_kicad_serving_no_board(status);
        let ctx = ctx_talking_to(server.address().to_string());

        let result = super::handle_add_mounting_hole(
            &json!({
                "board": board.to_string_lossy(),
                "x": 5.0,
                "y": 6.0,
                "reference": "H1"
            }),
            &ctx,
        )
        .await
        .unwrap();

        let text = super::mounting_hole_tests::result_text(&result);
        assert!(result.is_error, "{status:?} was written: {text}");
        assert!(
            text.contains("The board file was not modified"),
            "{status:?}: {text}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), before, "{status:?}");
    }
}

/// The other gate's half of the same preserved mapping. The file-only
/// guard, for tools with no IPC path, lets the edit through when KiCad
/// serves no board, as it let any rejection through before #656. The two
/// gates disagree about this state and that disagreement is #577's to
/// settle; pinned here so it cannot move by accident.
#[tokio::test]
async fn the_file_only_guard_still_lets_an_unserved_endpoint_through() {
    for status in SERVING_NO_BOARD {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let server = spawn_kicad_serving_no_board(status);
        let ctx = ctx_talking_to(server.address().to_string());

        let guarded = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
            .await
            .unwrap();

        assert!(
            guarded.is_none(),
            "{status:?} refused: {:?}",
            guarded.map(|result| super::mounting_hole_tests::result_text(&result))
        );
    }
}

#[tokio::test]
async fn a_file_only_guard_blocks_a_previously_live_board_after_transport_loss() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let ctx = ctx_talking_to(String::new());
    ctx.board_session.observe_live(&board);

    let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
        .await
        .unwrap()
        .expect("the edit must be refused");

    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback")
    );
}

#[tokio::test]
async fn an_operation_rejected_after_identification_still_protects_the_next_call() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let server = spawn_one_document_response(&board);
    let ctx = ctx_talking_to(server.address().to_string());

    let rejected = with_bound_board_ipc_classified(&ctx, &board, |_, _| -> anyhow::Result<()> {
        anyhow::bail!("mock mutation rejected after board identification")
    })
    .await
    .unwrap();
    assert!(matches!(
        rejected,
        Err(copperpour_ipc::IpcFailure::Rejected { .. })
    ));
    drop(server);

    let next = attempt_ipc_write(&ctx, &board, "next write", |_| Ok(()))
        .await
        .unwrap();
    let BoardWrite::Refused(result) = next else {
        panic!("the next file fallback must be refused")
    };
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback")
    );
}

/// A refusal Copperpour makes inside a write is worded as its own even
/// when the writer names no argument for it, and the board file is left
/// alone (#240). Writers that name one are served in `pcb_copper_check`.
#[tokio::test]
async fn a_refusal_from_a_writer_naming_no_argument_is_still_copperpours_own() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let server = spawn_one_document_response(&board);
    let ctx = ctx_talking_to(server.address().to_string());
    let answer = attempt_ipc_write::<(), _>(&ctx, &board, "test write", |_| {
        Err(copperpour_ipc::PreflightRefusal::new(
            copperpour_ipc::PreflightCause::MissingReferences {
                references: vec!["R9".to_string()],
            },
            "footprint R9 not found on board",
        )
        .into())
    })
    .await
    .unwrap();
    let BoardWrite::Refused(result) = answer else {
        panic!("a refusal must not permit the file write")
    };
    let text = super::mounting_hole_tests::result_text(&result);
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["error"]["kind"], "invalid_argument");
    assert_eq!(value["error"]["field"], "reference");
    assert_eq!(
        value["message"],
        "The test write was not written: footprint R9 not found on board. The board file was \
         not modified."
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

#[tokio::test]
async fn uncertain_write_reports_unknown_without_file_fallback_or_no_mutation_claim() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let server = spawn_one_document_response(&board);
    let ctx = ctx_talking_to(server.address().to_string());
    let answer = attempt_ipc_write::<(), _>(&ctx, &board, "sync apply", |_| {
        Err(anyhow::Error::new(
            copperpour_ipc::client::IpcOutcomeUnknown {
                command: "CreateItems".into(),
                reason: "receive timed out".into(),
            },
        ))
    })
    .await
    .unwrap();
    let BoardWrite::Refused(result) = answer else {
        panic!("unknown must not permit file write")
    };
    assert!(result.is_error);
    let text = super::mounting_hole_tests::result_text(&result);
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["error"]["kind"], "ipc_outcome_unknown");
    assert_eq!(value["error"]["board_state"], "unknown");
    assert_eq!(value["error"]["retry_safe"], false);
    assert!(!text.contains("was not modified"));
    assert!(!text.contains("rejected"));
    assert_eq!(std::fs::read(&board).unwrap(), before);
    assert!(ctx.board_session.was_observed_live(&board));
}

#[tokio::test]
async fn rejection_before_board_identification_does_not_create_an_observation() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let server = super::mounting_hole_tests::spawn_rejecting_kicad();
    let ctx = ctx_talking_to(server.address().to_string());

    let result = with_bound_board_ipc_classified(&ctx, &board, |_, _| Ok(()))
        .await
        .unwrap();

    assert!(matches!(
        result,
        Err(copperpour_ipc::IpcFailure::Rejected { .. })
    ));
    assert!(!ctx.board_session.was_observed_live(&board));
}

#[tokio::test]
async fn recovered_write_preserves_abort_evidence_and_never_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let server = spawn_one_document_response(&board);
    let ctx = ctx_talking_to(server.address().to_string());
    let answer = attempt_ipc_write::<(), _>(&ctx, &board, "sync apply", |_| {
        Err(anyhow::Error::new(
            copperpour_ipc::client::IpcBatchRecovered {
                commit_id: "observed-id".into(),
            },
        ))
    })
    .await
    .unwrap();
    let BoardWrite::Refused(result) = answer else {
        panic!("recovery must not become success or file permission")
    };
    assert!(result.is_error);
    let value: serde_json::Value =
        serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
    assert_eq!(value["error"]["kind"], "ipc_batch_recovered");
    assert_eq!(value["error"]["board_state"], "unchanged");
    assert_eq!(value["error"]["drop_confirmed"], true);
    assert_eq!(value["error"]["retry_safe"], false);
    assert_eq!(std::fs::read(&board).unwrap(), before);
    assert!(ctx.board_session.was_observed_live(&board));
}

/// KiCad up on another project is the ordinary state of a machine where
/// one board is being edited by hand and another by Copperpour. It used to
/// classify as a rejection, so every `attempt_ipc_write` caller refused
/// and wrote nothing, quoting a KiCad that had said no such thing.
#[tokio::test]
async fn a_kicad_holding_another_project_edits_this_board_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let elsewhere = dir.path().join("other.kicad_pcb");
    let server = super::board_mock::spawn_kicad_holding_boards(&[elsewhere.as_path()], |_| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let result = handle_add_mounting_hole(
        &json!({
            "board": board.to_str().unwrap(),
            "x": 5.0, "y": 6.0, "drill_diameter": 3.2, "reference": "H1"
        }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!result.is_error, "handler errored: {:?}", result.content);
    let body: serde_json::Value =
        serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
    assert_eq!(body["source"], json!("file"));
    assert_eq!(body["fallback_reason"]["kind"], json!("board_not_open"));
    assert!(
        body["fallback_reason"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("other.kicad_pcb"))
    );
    assert!(std::fs::read_to_string(&board).unwrap().contains("H1"));
    assert!(
        body["warning"]
            .as_str()
            .is_some_and(|warning| warning.contains("is not open in KiCad")),
        "the warning must cover the path taken, not only an unreachable transport: {}",
        body["warning"]
    );
    assert!(
        !ctx.board_session.was_observed_live(&board),
        "KiCad never had this board, so it must not count as observed live"
    );
}

/// The other half: KiCad running with nothing open, which is what a user
/// who has just launched it has.
#[tokio::test]
async fn a_kicad_with_no_board_open_edits_the_board_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let server = super::board_mock::spawn_kicad_holding_boards(&[], |_| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let write = attempt_ipc_write(&ctx, &board, "test edit", |_| Ok(()))
        .await
        .unwrap();

    assert!(
        matches!(write, BoardWrite::File(_)),
        "an empty document list is not a refusal"
    );
}

/// The board this session watched KiCad hold, which KiCad no longer has:
/// a crash and restart, or a close mid-operation. The transport being
/// reachable again says nothing about the work that board carried, so
/// this stays the #240 refusal rather than joining the file path.
#[tokio::test]
async fn a_board_closed_since_copperpour_saw_it_live_still_refuses_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let elsewhere = dir.path().join("other.kicad_pcb");
    let server = super::board_mock::spawn_kicad_holding_boards(&[elsewhere.as_path()], |_| None);
    let ctx = ctx_talking_to(server.address().to_string());
    ctx.board_session.observe_live(&board);

    let write = attempt_ipc_write(&ctx, &board, "next write", |_| Ok(()))
        .await
        .unwrap();

    let BoardWrite::Refused(result) = write else {
        panic!("a board KiCad has since closed must not take the file path")
    };
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback")
    );
    assert!(
        super::mounting_hole_tests::result_text(&result).contains("no longer has it open"),
        "the refusal must name what actually changed"
    );
}

/// The same distinction for the no-IPC-path gate beside it, whose doc
/// comment has always claimed it — until now nothing held it to it (#241).
#[tokio::test]
async fn a_file_only_edit_proceeds_while_kicad_holds_another_project() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let elsewhere = dir.path().join("other.kicad_pcb");
    let server = super::board_mock::spawn_kicad_holding_boards(&[elsewhere.as_path()], |_| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let refusal = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
        .await
        .unwrap();

    assert!(
        refusal.is_none(),
        "a KiCad holding a different board does not interfere with this file"
    );
}
