//! The gate between "KiCad answered" and "the saved file is authoritative".
//!
//! `BoardNotOpen` is what unlocks a direct file write, so it may only be
//! reached from an open-document list that was read in full. Every shape that
//! cannot be placed on disk — no identifier, an empty or bare filename, a
//! duplicate — has to stop there instead, because a record Copperpour skipped is
//! not evidence that the board is closed (#426).
use super::*;
use crate::tools::pcb_board::board_mock::{
    board_document, ctx_talking_to, spawn_kicad_reporting_documents,
};
use copperpour_ipc::proto::kiapi;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn kind_of(result: &CallToolResult) -> Option<String> {
    crate::mcp::error::extract_error_kind(result)
}

/// A document KiCad reports that Copperpour cannot place on disk: a bare
/// filename with no project directory. KiCad's own contract pairs a bare
/// `board_filename` with `ProjectSpecifier.path`; without one there is no
/// directory, and the record names no file.
fn unplaceable_document() -> kiapi::common::types::DocumentSpecifier {
    board_document("mystery.kicad_pcb")
}

fn document_without_identifier() -> kiapi::common::types::DocumentSpecifier {
    kiapi::common::types::DocumentSpecifier {
        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
        project: None,
        identifier: None,
    }
}

/// Run a write against a KiCad reporting `documents`, and report both the
/// outcome and whether the write closure was ever entered.
async fn write_against(
    board: &std::path::Path,
    documents: Vec<kiapi::common::types::DocumentSpecifier>,
) -> (BoardWrite<()>, bool) {
    let server = spawn_kicad_reporting_documents(documents, |_| None);
    let ctx = ctx_talking_to(server.address().to_string());
    let entered = Arc::new(AtomicBool::new(false));
    let flag = entered.clone();
    let outcome = attempt_ipc_write(&ctx, board, "test write", move |_| {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    })
    .await
    .unwrap();
    (outcome, entered.load(Ordering::SeqCst))
}

/// The defect: the unresolvable record was skipped, the requested board
/// was then "not open", and a file write proceeded on evidence nobody had
/// read.
#[tokio::test]
async fn an_unplaceable_open_document_refuses_and_leaves_the_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();

    let (outcome, entered) = write_against(&board, vec![unplaceable_document()]).await;

    let BoardWrite::Refused(result) = outcome else {
        panic!("an unidentifiable open document must not authorize a file write")
    };
    assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
    assert!(!entered, "the IPC write closure must not run");
    assert_eq!(std::fs::read(&board).unwrap(), before, "board bytes");
}

#[tokio::test]
async fn a_document_with_no_identifier_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());

    let (outcome, entered) = write_against(&board, vec![document_without_identifier()]).await;

    let BoardWrite::Refused(result) = outcome else {
        panic!("a document with no identifier must not authorize a file write")
    };
    assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
    assert!(!entered);
}

#[tokio::test]
async fn an_empty_board_filename_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());

    let (outcome, _) = write_against(&board, vec![board_document("")]).await;

    let BoardWrite::Refused(result) = outcome else {
        panic!("an empty board filename must not authorize a file write")
    };
    assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
}

/// One unreadable record poisons the verdict even beside a readable one.
/// "Board A is open" says nothing about board B, so a list containing a
/// record that might be B cannot prove B closed.
#[tokio::test]
async fn one_unplaceable_document_beside_a_readable_one_still_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let elsewhere = dir.path().join("other.kicad_pcb");

    let (outcome, entered) = write_against(
        &board,
        vec![
            board_document(&elsewhere.to_string_lossy()),
            unplaceable_document(),
        ],
    )
    .await;

    assert!(matches!(outcome, BoardWrite::Refused(_)));
    assert!(!entered);
}

/// KiCad opening one board twice is not a list Copperpour models, so it is
/// not one absence can be read from either.
#[tokio::test]
async fn a_duplicated_open_document_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let elsewhere = dir.path().join("other.kicad_pcb");
    let twice = board_document(&elsewhere.to_string_lossy());

    let (outcome, entered) = write_against(&board, vec![twice.clone(), twice]).await;

    let BoardWrite::Refused(result) = outcome else {
        panic!("a duplicated open document must not authorize a file write")
    };
    assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
    assert!(!entered);
}

/// And the requested board itself reported twice: there is no single
/// document an edit would reach, so neither path may run.
#[tokio::test]
async fn the_requested_board_reported_twice_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let twice = board_document(&board.to_string_lossy());

    let (outcome, entered) = write_against(&board, vec![twice.clone(), twice]).await;

    let BoardWrite::Refused(result) = outcome else {
        panic!("the requested board open twice must not be resolved by order")
    };
    assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_target"));
    assert!(!entered, "no single document to address");
}

/// A positive identification is the safe direction — the operation goes to
/// KiCad, not to the file — so it is not withheld because some *other*
/// open document is unreadable.
#[tokio::test]
async fn a_positive_match_is_not_blocked_by_another_unreadable_document() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());

    let (outcome, entered) = write_against(
        &board,
        vec![
            unplaceable_document(),
            board_document(&board.to_string_lossy()),
        ],
    )
    .await;

    assert!(
        matches!(outcome, BoardWrite::Ipc(())),
        "KiCad holds this board; the edit belongs there"
    );
    assert!(entered);
}

/// The empty list is its own answer and always was: KiCad is running with
/// nothing open, which is what a freshly launched editor looks like.
#[tokio::test]
async fn an_empty_open_document_list_edits_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());

    let (outcome, entered) = write_against(&board, vec![]).await;

    assert!(matches!(outcome, BoardWrite::File(NoLiveBoard::NotOpen(_))));
    assert!(!entered, "there was no board to address over IPC");
}

/// The file-only guard reaches the same verdict from the same evidence.
#[tokio::test]
async fn the_file_only_guard_refuses_an_unplaceable_open_document() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let server = spawn_kicad_reporting_documents(vec![unplaceable_document()], |_| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
        .await
        .unwrap()
        .expect("an unidentifiable open document must refuse the edit");

    assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

/// Ambiguity is not a rejection either. KiCad declined nothing — it was
/// never asked — and reporting a refusal it did not make is the same
/// misreading in the other direction.
#[tokio::test]
async fn ambiguity_is_reported_as_itself_not_as_a_kicad_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());

    let (outcome, _) = write_against(&board, vec![unplaceable_document()]).await;

    let BoardWrite::Refused(result) = outcome else {
        panic!("expected a refusal")
    };
    let text = super::mounting_hole_tests::result_text(&result);
    assert!(!text.contains("rejected"), "{text}");
    assert!(text.contains("cannot be compared safely"), "{text}");
}

/// A board this session watched KiCad hold stays protected: an unreadable
/// list cannot release it any more than a proven-closed one can.
#[tokio::test]
async fn a_previously_live_board_stays_refused_under_ambiguity() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::mounting_hole_tests::blank_board(dir.path());
    let server = spawn_kicad_reporting_documents(vec![unplaceable_document()], |_| None);
    let ctx = ctx_talking_to(server.address().to_string());
    ctx.board_session.observe_live(&board);

    let outcome = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
        .await
        .unwrap();

    assert!(matches!(outcome, BoardWrite::Refused(_)));
}
