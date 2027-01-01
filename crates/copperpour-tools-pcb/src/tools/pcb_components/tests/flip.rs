use super::fallback::{FLIP_FOOTPRINT, spawn_rejecting_kicad};
use super::*;
use copperpour_sexp::board::footprint_reference_str;

/// The flip on a KiCad 10 board.
fn flip_footprint_block(footprint: &str, stack: CopperStack) -> anyhow::Result<String> {
    super::super::flip_footprint_block(
        footprint,
        stack,
        copperpour_ipc::transform::FootprintZoneFrame::Board,
    )
}

fn flip_board(footprints: &[&str], eol: &str) -> String {
    let body = footprints
        .iter()
        .flat_map(|footprint| footprint.lines())
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join(eol);
    format!(
        "(kicad_pcb{eol}  (version 20260206){eol}  (generator \"pcbnew\"){eol}  \
         (net 0 \"\"){eol}{body}{eol}){eol}"
    )
}

#[test]
fn flip_footprint_matches_kicads_library_frame_transform() {
    let flipped = flip_footprint_block(FLIP_FOOTPRINT, two_layers()).unwrap();

    assert!(flipped.contains("(layer \"B.Cu\")"), "{flipped}");
    assert!(flipped.contains("(at 10 20 -30)"), "{flipped}");
    assert!(flipped.contains("(at 1 2 140)"), "{flipped}");
    assert!(flipped.contains("(layer \"B.SilkS\")"), "{flipped}");
    assert!(flipped.contains("(justify left mirror)"), "{flipped}");
    assert!(flipped.contains("(start 1 -2)"), "{flipped}");
    assert!(flipped.contains("(end 3 -4)"), "{flipped}");
    assert!(flipped.contains("(start 5 -6)"), "{flipped}");
    assert!(flipped.contains("(mid 3 -4)"), "{flipped}");
    assert!(flipped.contains("(end 1 -2)"), "{flipped}");
    assert!(flipped.contains("(xy 1 -2)"), "{flipped}");
    assert!(flipped.contains("(at 2 -3 310)"), "{flipped}");
    assert!(
        flipped.contains("(layers \"B.Cu\" \"B.Paste\" \"B.Mask\")"),
        "{flipped}"
    );
    // The model is carried through verbatim. That is only safe because a
    // model whose placement a flip would have to move is refused outright
    // — see `a_model_a_flip_would_move_is_refused`. `rotate.z` is not one
    // of those: a flip does not touch Z.
    assert!(
        flipped.contains("(offset (xyz 0 0 0))") && flipped.contains("(rotate (xyz 0 0 90))"),
        "a model a flip does not move must survive verbatim: {flipped}"
    );
    assert!(copperpour_sexp::parse_sexp(&flipped).is_ok());
}

/// A property with no position is metadata, not geometry, and must not
/// stop the flip.
///
/// KiCad writes `(property ki_fp_filters "R_* Resistor_*")` — a bare
/// token, no `(at …)`, no layer — into every footprint it places from a
/// library. There are **779** of them across the 19 boards in
/// `share/kicad/demos`. Requiring exactly one `(at …)` on every property
/// therefore refused practically every real board with "property must
/// contain exactly one direct (at ...) block", which is what the first
/// live run of this tool hit on the stock ecc83 demo.
///
/// Nothing offline could have caught it: the synthetic fixture has only
/// positioned properties.
#[test]
fn a_positionless_property_does_not_block_the_flip() {
    let with_metadata = FLIP_FOOTPRINT.replace(
        "  (pad \"1\"",
        "  (property ki_fp_filters \"R_* Resistor_*\")\n  (pad \"1\"",
    );
    assert!(
        with_metadata.contains("ki_fp_filters"),
        "fixture must carry the metadata property"
    );

    let flipped = flip_footprint_block(&with_metadata, two_layers())
        .expect("a positionless property must not block the flip");

    // Carried through untouched — it has no geometry to mirror.
    assert!(
        flipped.contains("(property ki_fp_filters \"R_* Resistor_*\")"),
        "{flipped}"
    );
    // And the positioned ones still flipped.
    assert!(flipped.contains("(layer \"B.Cu\")"), "{flipped}");
    assert!(copperpour_sexp::parse_sexp(&flipped).is_ok());
}

/// A footprint that is not on either copper side has no "other side" to
/// flip to, so it is refused rather than moved to one.
///
/// Reachable on any board a user hand-edited or an older tool wrote — and
/// the guard existed with nothing exercising it, which the neuter pass
/// found.
#[tokio::test]
async fn a_footprint_on_neither_side_of_the_board_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("inner.kicad_pcb");
    let stranded = FLIP_FOOTPRINT.replace("(layer \"F.Cu\")", "(layer \"In1.Cu\")");
    let before = flip_board(&[&stranded], "\n");
    std::fs::write(&board, &before).unwrap();

    let refusal = handle_flip_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "layer": "B.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(refusal.is_error, "{:?}", refusal.content);
    let text = result_text(&refusal);
    assert!(text.contains("In1.Cu"), "{text}");
    assert!(text.contains("neither side"), "{text}");
    assert_eq!(std::fs::read_to_string(board).unwrap(), before);
}

/// KiCad's own flip transforms a model's Y offset and its X/Y rotation.
/// This path does not transform models at all, so rather than silently
/// leave one behind it refuses — the same policy the rest of the flip
/// applies to geometry it cannot mirror.
///
/// Refusing costs almost nothing. Across all **14,818** footprints in
/// KiCad 10's standard libraries carrying a `(model …)`, `offset.y` is
/// non-zero in **3** and `rotate.x`/`rotate.y` in **none**; the worst is
/// `RaspberryPi_Pico_Common_THT` at -24.13 mm, which would put its model
/// roughly 48 mm out. The 84 with a non-zero `rotate.z` are unaffected.
#[test]
fn a_model_a_flip_would_move_is_refused() {
    for (label, replacement, needle) in [
        ("offset.y", "(offset (xyz 0 -24.13 0))", "offset.y"),
        ("rotate.x", "(rotate (xyz 90 0 0))", "rotate.x"),
        ("rotate.y", "(rotate (xyz 0 90 0))", "rotate.y"),
    ] {
        let source = FLIP_FOOTPRINT
            .replace("(offset (xyz 0 0 0))", replacement)
            .replace("(rotate (xyz 0 0 90))", replacement);
        let error = flip_footprint_block(&source, two_layers())
            .unwrap_err()
            .to_string();
        assert!(error.contains(needle), "{label}: {error}");
        assert!(error.contains("would have to move it"), "{label}: {error}");
    }

    // The fields a flip leaves alone must not trip it.
    for untouched in ["(offset (xyz 8.89 0 0))", "(rotate (xyz 0 0 90))"] {
        let source = FLIP_FOOTPRINT
            .replace("(offset (xyz 0 0 0))", untouched)
            .replace("(rotate (xyz 0 0 90))", untouched);
        assert!(
            flip_footprint_block(&source, two_layers()).is_ok(),
            "{untouched} is not moved by a flip and must be accepted"
        );
    }
}

#[tokio::test]
async fn unreachable_ipc_flips_an_existing_footprint_to_the_requested_side() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    std::fs::write(
        &board,
        format!(
            "(kicad_pcb\n  (version 20260206)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n{}\n)\n",
            FLIP_FOOTPRINT
                .lines()
                .map(|line| format!("  {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();

    let flipped = handle_flip_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "layer": "B.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!flipped.is_error, "{:?}", flipped.content);
    let result: serde_json::Value =
        serde_json::from_str(&result_text(&flipped)).expect("flip result must be JSON");
    assert_eq!(result["source"], "file");
    assert_eq!(result["layer"], "B.Cu");
    let written = std::fs::read_to_string(&board).unwrap();
    assert!(written.contains("(layer \"B.Cu\")"), "{written}");
    assert!(written.contains("(layers \"B.Cu\" \"B.Paste\" \"B.Mask\")"));

    let repeated = handle_flip_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "layer": "B.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!repeated.is_error, "{:?}", repeated.content);
    assert_eq!(std::fs::read_to_string(board).unwrap(), written);
}

#[tokio::test]
async fn a_reachable_kicad_that_rejects_the_flip_never_touches_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    let before = format!(
        "(kicad_pcb\n  (version 20260206)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n{}\n)\n",
        FLIP_FOOTPRINT
            .lines()
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    std::fs::write(&board, &before).unwrap();
    let server = spawn_rejecting_kicad();
    let ctx = ToolContext::new(
        crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );

    let flipped = handle_flip_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "layer": "B.Cu",
        }),
        &ctx,
    )
    .await
    .unwrap();

    // Since #604, flip_component performs the write over IPC via
    // attempt_ipc_write, exactly like set_component_placements: a
    // reachable KiCad that answers but rejects the request may be alive
    // and holding this exact board, so the file must not be touched —
    // "Rejected" fails closed rather than falling back to the file
    // (mirrors `a_reachable_kicad_that_rejects_never_touches_the_file`).
    assert!(
        flipped.is_error,
        "a rejection must not be reported as success"
    );
    let text = result_text(&flipped);
    assert!(
        text.contains("rejected the footprint flip") && text.contains("not modified"),
        "the error must say the file was left alone: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        before,
        "a reachable KiCAD that says no must never trigger the file fallback"
    );
}

/// A rep0 endpoint playing a KiCad that holds `board` open with one
/// footprint on it, answering `GetItems`/`BeginCommit`/`EndCommit`/
/// `GetVersion`, and dispatching `FlipItems` to `flip_items`. Exercises
/// `handle_flip_component`'s IPC path end-to-end through
/// `attempt_ipc_write` (issue #604) — not just `flip_footprint` in
/// isolation, which `flip_footprint_test.rs` already covers.
fn spawn_flip_capable_kicad(
    board: &std::path::Path,
    footprint: std::sync::Arc<
        std::sync::Mutex<copperpour_ipc::proto::kiapi::board::types::FootprintInstance>,
    >,
    flip_items: impl Fn(
        &copperpour_ipc::proto::kiapi::board::commands::FlipItems,
        &mut copperpour_ipc::proto::kiapi::board::types::FootprintInstance,
    ) -> copperpour_ipc::proto::kiapi::board::commands::FlipItemsResponse
    + Send
    + 'static,
) -> crate::test_support::MockIpcServer {
    use copperpour_ipc::proto::kiapi;
    use prost::Message;

    let board = board.to_string_lossy().to_string();
    crate::test_support::MockIpcServer::spawn("flip-capable-kicad", move |request| {
        let command = request.message.expect("a command");
        let body = if command.type_url.ends_with("GetOpenDocuments") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![kiapi::common::types::DocumentSpecifier {
                        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                        project: None,
                        identifier: Some(
                            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                                board.clone(),
                            ),
                        ),
                    }],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else if command.type_url.ends_with("GetItems") {
            let fp = footprint.lock().unwrap().clone();
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![copperpour_ipc::builders::pack_any(
                        &fp,
                        "kiapi.board.types.FootprintInstance",
                    )],
                },
                "kiapi.common.commands.GetItemsResponse",
            ))
        } else if command.type_url.ends_with("BeginCommit") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "flip-commit".to_string(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            ))
        } else if command.type_url.ends_with("EndCommit") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            ))
        } else if command.type_url.ends_with("kiapi.board.commands.FlipItems") {
            let flip = kiapi::board::commands::FlipItems::decode(command.value.as_slice()).unwrap();
            let mut held = footprint.lock().unwrap();
            let response = flip_items(&flip, &mut held);
            Some(copperpour_ipc::builders::pack_any(
                &response,
                "kiapi.board.commands.FlipItemsResponse",
            ))
        } else if command.type_url.ends_with("GetVersion") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetVersionResponse {
                    version: Some(kiapi::common::types::KiCadVersion {
                        major: 10,
                        minor: 0,
                        patch: 5,
                        full_version: "10.0.5".to_string(),
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            ))
        } else {
            None
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: body,
        }
    })
}

pub(super) fn flip_test_footprint(
    reference: &str,
    kiid: &str,
    layer: copperpour_ipc::proto::kiapi::board::types::BoardLayer,
) -> copperpour_ipc::proto::kiapi::board::types::FootprintInstance {
    use copperpour_ipc::proto::kiapi;
    kiapi::board::types::FootprintInstance {
        id: Some(kiapi::common::types::Kiid {
            value: kiid.to_string(),
        }),
        position: Some(copperpour_ipc::builders::vec2(10.0, 20.0)),
        orientation: Some(kiapi::common::types::Angle { value_degrees: 0.0 }),
        layer: layer as i32,
        reference_field: Some(kiapi::board::types::Field {
            name: "Reference".to_string(),
            text: Some(kiapi::board::types::BoardText {
                text: Some(kiapi::common::types::Text {
                    text: reference.to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
        definition: Some(kiapi::board::types::Footprint {
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn flip_over_ipc_succeeds_when_kicad_holds_this_exact_board() {
    use copperpour_ipc::proto::kiapi;

    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
    let before = std::fs::read_to_string(&board).unwrap();

    let footprint = std::sync::Arc::new(std::sync::Mutex::new(flip_test_footprint(
        "U1",
        "U1-kiid",
        kiapi::board::types::BoardLayer::BlFCu,
    )));
    let server = spawn_flip_capable_kicad(&board, footprint, |flip, held| {
        assert_eq!(
            flip.direction(),
            kiapi::board::commands::BoardFlipDirection::BfdTopBottom
        );
        held.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
        let item = copperpour_ipc::builders::pack_any(held, "kiapi.board.types.FootprintInstance");
        kiapi::board::commands::FlipItemsResponse {
            header: None,
            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
            flipped_items: vec![kiapi::board::commands::ItemFlipResult {
                status: Some(kiapi::common::commands::ItemStatus {
                    code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                    error_message: String::new(),
                }),
                item: Some(item),
            }],
        }
    });
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

    let result = handle_flip_component(
        &json!({"board": board, "reference": "U1", "layer": "B.Cu"}),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body: serde_json::Value = serde_json::from_str(&result_text(&result)).expect("json result");
    assert_eq!(body["source"], "ipc");
    assert_eq!(body["layer"], "B.Cu");
    assert_eq!(body["flipped"], "U1");
    // The IPC path never touches the file.
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

/// `kiid` reaches the live flip: a stale one is refused before any
/// write, and the footprint's own one flips it (#880).
#[tokio::test]
async fn flip_over_ipc_takes_kiid_and_refuses_a_stale_one() {
    use copperpour_ipc::proto::kiapi;

    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
    let footprint = std::sync::Arc::new(std::sync::Mutex::new(flip_test_footprint(
        "U1",
        "U1-kiid",
        kiapi::board::types::BoardLayer::BlFCu,
    )));
    let server = spawn_flip_capable_kicad(&board, footprint.clone(), |_, held| {
        held.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
        let item = copperpour_ipc::builders::pack_any(held, "kiapi.board.types.FootprintInstance");
        kiapi::board::commands::FlipItemsResponse {
            header: None,
            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
            flipped_items: vec![kiapi::board::commands::ItemFlipResult {
                status: Some(kiapi::common::commands::ItemStatus {
                    code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                    error_message: String::new(),
                }),
                item: Some(item),
            }],
        }
    });
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());
    let flip =
        |kiid: &str| json!({"board": board, "reference": "U1", "layer": "B.Cu", "kiid": kiid});

    let stale = handle_flip_component(&flip("not-on-the-board"), &ctx)
        .await
        .unwrap();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&stale).as_deref(),
        Some("stale_target"),
        "{}",
        result_text(&stale)
    );
    assert_eq!(
        footprint.lock().unwrap().layer,
        kiapi::board::types::BoardLayer::BlFCu as i32
    );

    let pinned = handle_flip_component(&flip("U1-kiid"), &ctx).await.unwrap();
    assert!(!pinned.is_error, "{}", result_text(&pinned));
    let body: serde_json::Value = serde_json::from_str(&result_text(&pinned)).unwrap();
    assert_eq!(body["kiid"], "U1-kiid");
    assert_eq!(body["layer"], "B.Cu");
}

/// A live flip refused as ambiguous names each KIID, for a retry with
/// `kiid`.
#[test]
fn an_ambiguous_live_flip_is_refused_naming_each_kiid() {
    let result = flip_outcome_result(copperpour_ipc::IpcFlipOutcome::AmbiguousTarget {
        target: "REF**".to_string(),
        candidates: vec!["a-kiid".to_string(), "b-kiid".to_string()],
        reason: "Footprint reference 'REF**' matches 2 placed footprints".to_string(),
    });
    assert!(result.is_error);
    let body: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
    assert_eq!(body["error"]["target"], "REF**", "{body}");
    assert_eq!(
        body["error"]["candidates"],
        json!(["a-kiid", "b-kiid"]),
        "{body}"
    );
}

#[tokio::test]
async fn flip_over_ipc_reports_unsupported_capability_on_as_unhandled() {
    use copperpour_ipc::proto::kiapi;

    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
    let before = std::fs::read_to_string(&board).unwrap();

    let footprint = std::sync::Arc::new(std::sync::Mutex::new(flip_test_footprint(
        "U1",
        "U1-kiid",
        kiapi::board::types::BoardLayer::BlFCu,
    )));
    let board_for_mock = board.clone();
    let server = crate::test_support::MockIpcServer::spawn("flip-unsupported", move |request| {
        let command = request.message.expect("a command");
        let body = if command.type_url.ends_with("GetOpenDocuments") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![kiapi::common::types::DocumentSpecifier {
                        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                        project: None,
                        identifier: Some(
                            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                                board_for_mock.to_string_lossy().to_string(),
                            ),
                        ),
                    }],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else if command.type_url.ends_with("GetItems") {
            let fp = footprint.lock().unwrap().clone();
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![copperpour_ipc::builders::pack_any(
                        &fp,
                        "kiapi.board.types.FootprintInstance",
                    )],
                },
                "kiapi.common.commands.GetItemsResponse",
            ))
        } else if command.type_url.ends_with("BeginCommit") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "flip-commit".to_string(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            ))
        } else if command.type_url.ends_with("EndCommit") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            ))
        } else if command.type_url.ends_with("GetVersion") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetVersionResponse {
                    version: Some(kiapi::common::types::KiCadVersion {
                        major: 10,
                        minor: 0,
                        patch: 5,
                        full_version: "10.0.5".to_string(),
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            ))
        } else if command.type_url.ends_with("kiapi.board.commands.FlipItems") {
            // AS_UNHANDLED: 10.0.5 predates the native FlipItems handler.
            return kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsUnhandled as i32,
                    error_message: "FlipItems is not handled".to_string(),
                }),
                header: None,
                message: None,
            };
        } else {
            None
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: body,
        }
    });
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

    let result = handle_flip_component(
        &json!({"board": board, "reference": "U1", "layer": "B.Cu"}),
        &ctx,
    )
    .await
    .unwrap();

    assert!(
        result.is_error,
        "AS_UNHANDLED must not be reported as success"
    );
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsupported_capability")
    );
    let parsed: serde_json::Value =
        serde_json::from_str(&result_text(&result)).expect("json error body");
    assert_eq!(parsed["error"]["kicad_version"], "10.0.5");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

#[tokio::test]
async fn flip_over_ipc_reports_uncertain_outcome_when_readback_disagrees() {
    use copperpour_ipc::proto::kiapi;

    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
    let before = std::fs::read_to_string(&board).unwrap();

    let footprint = std::sync::Arc::new(std::sync::Mutex::new(flip_test_footprint(
        "U1",
        "U1-kiid",
        kiapi::board::types::BoardLayer::BlFCu,
    )));
    // The mutation response claims success and a new layer, but the mock
    // never actually updates `held` — so the fresh readback GetItems that
    // follows still reports F.Cu. This is exactly the divergence the
    // readback guard exists to catch (issue #604 acceptance criteria).
    let server = spawn_flip_capable_kicad(&board, footprint, |_flip, held| {
        let mut echoed = held.clone();
        echoed.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
        let item =
            copperpour_ipc::builders::pack_any(&echoed, "kiapi.board.types.FootprintInstance");
        kiapi::board::commands::FlipItemsResponse {
            header: None,
            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
            flipped_items: vec![kiapi::board::commands::ItemFlipResult {
                status: Some(kiapi::common::commands::ItemStatus {
                    code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                    error_message: String::new(),
                }),
                item: Some(item),
            }],
        }
    });
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

    let result = handle_flip_component(
        &json!({"board": board, "reference": "U1", "layer": "B.Cu"}),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error, "an unconfirmed mutation is not a success");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("mutation_outcome_uncertain")
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

#[tokio::test]
async fn flip_refuses_the_exact_open_board_without_touching_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    let before = format!(
        "(kicad_pcb\n  (version 20260206)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n{}\n)\n",
        FLIP_FOOTPRINT
            .lines()
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    std::fs::write(&board, &before).unwrap();
    let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(&board, |_| None);
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

    let result = handle_flip_component(
        &json!({"board": board, "reference": "U1", "layer": "B.Cu"}),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert!(result_text(&result).contains("footprint flip"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

#[tokio::test]
async fn flip_proceeds_when_kicad_holds_a_different_board() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("flip.kicad_pcb");
    let other = tmp.path().join("other.kicad_pcb");
    let before = format!(
        "(kicad_pcb\n  (version 20260206)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n{}\n)\n",
        FLIP_FOOTPRINT
            .lines()
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    std::fs::write(&board, &before).unwrap();
    std::fs::write(&other, "").unwrap();
    let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(&other, |_| None);
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

    let result = handle_flip_component(
        &json!({"board": board, "reference": "U1", "layer": "B.Cu"}),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    assert_ne!(std::fs::read_to_string(&board).unwrap(), before);
}

#[test]
fn flip_refuses_custom_pad_geometry_instead_of_corrupting_it() {
    let custom = FLIP_FOOTPRINT.replace("roundrect (at 2 3 50)", "custom (at 2 3 50)");

    let error = flip_footprint_block(&custom, two_layers()).unwrap_err();

    assert!(error.to_string().contains("custom pads"));
}

#[test]
fn flip_refuses_nested_drill_offsets_instead_of_mirroring_only_part_of_the_padstack() {
    let offset_drill = FLIP_FOOTPRINT.replace(
        "(roundrect_rratio 0.25)",
        "(roundrect_rratio 0.25)\n    (drill oval 0.4 0.8 (offset 0.2 0.1))",
    );

    let error = flip_footprint_block(&offset_drill, two_layers()).unwrap_err();

    assert!(error.to_string().contains("offset"), "{error}");
}

#[test]
fn flip_does_not_mirror_text_on_a_non_side_specific_layer() {
    let user_text = FLIP_FOOTPRINT.replace(
        "(layer \"F.SilkS\")\n    (effects (font (size 1 1)) (justify left))",
        "(layer \"User.Drawings\")\n    (effects (font (size 1 1)) (justify left))",
    );

    let flipped = flip_footprint_block(&user_text, two_layers()).unwrap();

    assert!(flipped.contains("(layer \"User.Drawings\")"), "{flipped}");
    assert!(flipped.contains("(justify left)"), "{flipped}");
    assert!(!flipped.contains("(justify left mirror)"), "{flipped}");
}

#[test]
fn supported_footprint_round_trip_restores_the_original_semantics() {
    let no_justify = FLIP_FOOTPRINT.replace(" (justify left)", "");
    let back = flip_footprint_block(&no_justify, two_layers()).unwrap();
    let front = flip_footprint_block(&back, two_layers()).unwrap();

    assert_eq!(
        copperpour_sexp::parse_sexp(&front).unwrap(),
        copperpour_sexp::parse_sexp(&no_justify).unwrap()
    );
}

#[test]
fn non_cardinal_root_orientation_round_trips_without_drift() {
    let non_cardinal = FLIP_FOOTPRINT.replace("(at 10 20 30)", "(at 10 20 37.5)");

    let back = flip_footprint_block(&non_cardinal, two_layers()).unwrap();
    assert!(back.contains("(at 10 20 -37.5)"), "{back}");
    let front = flip_footprint_block(&back, two_layers()).unwrap();

    assert_eq!(
        copperpour_sexp::parse_sexp(&front).unwrap(),
        copperpour_sexp::parse_sexp(&non_cardinal).unwrap()
    );
}

#[test]
fn through_hole_pad_layers_survive_a_flip_round_trip() {
    let through_hole = FLIP_FOOTPRINT.replace(
        "(pad \"1\" smd roundrect (at 2 3 50) (size 1 2)\n    \
         (layers \"F.Cu\" \"F.Paste\" \"F.Mask\")\n    (roundrect_rratio 0.25)",
        "(pad \"1\" thru_hole oval (at 2 3 50) (size 1 2)\n    \
         (drill oval 0.4 0.8)\n    (layers \"*.Cu\" \"*.Mask\")",
    );

    let back = flip_footprint_block(&through_hole, two_layers()).unwrap();
    assert!(back.contains("(layers \"*.Cu\" \"*.Mask\")"), "{back}");
    assert!(back.contains("(drill oval 0.4 0.8)"), "{back}");
    let front = flip_footprint_block(&back, two_layers()).unwrap();

    assert_eq!(
        copperpour_sexp::parse_sexp(&front).unwrap(),
        copperpour_sexp::parse_sexp(&through_hole).unwrap()
    );
}

#[test]
fn hidden_property_stays_hidden_when_flipped() {
    let hidden = FLIP_FOOTPRINT.replace(
        "(effects (font (size 1 1)) (justify left))",
        "(effects (font (size 1 1)) (justify left))\n    (hide yes)",
    );

    let flipped = flip_footprint_block(&hidden, two_layers()).unwrap();

    assert!(flipped.contains("(hide yes)"), "{flipped}");
    assert!(flipped.contains("(justify left mirror)"), "{flipped}");
}

#[test]
fn legacy_fp_text_reference_flips_and_round_trips() {
    let legacy = FLIP_FOOTPRINT.replace(
        "(property \"Reference\" \"U1\"",
        "(fp_text reference \"U1\"",
    );

    let back = flip_footprint_block(&legacy, two_layers()).unwrap();
    assert!(back.contains("(fp_text reference \"U1\""), "{back}");
    let front = flip_footprint_block(&back, two_layers()).unwrap();

    assert_eq!(
        copperpour_sexp::parse_sexp(&front).unwrap(),
        copperpour_sexp::parse_sexp(&legacy).unwrap()
    );
}

#[tokio::test]
async fn invalid_flip_layer_is_structured_and_leaves_the_board_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("invalid-layer.kicad_pcb");
    let before = flip_board(&[FLIP_FOOTPRINT], "\n");
    std::fs::write(&board, &before).unwrap();

    let result = handle_flip_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "layer": "In1.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(std::fs::read_to_string(board).unwrap(), before);
}

#[tokio::test]
async fn missing_and_duplicate_flip_references_leave_the_board_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_board = tmp.path().join("missing.kicad_pcb");
    let missing_before = flip_board(&[FLIP_FOOTPRINT], "\n");
    std::fs::write(&missing_board, &missing_before).unwrap();

    let missing = handle_flip_component(
        &json!({
            "board": missing_board.to_string_lossy(),
            "reference": "U404",
            "layer": "B.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(missing.is_error);
    assert_eq!(
        std::fs::read_to_string(&missing_board).unwrap(),
        missing_before
    );

    let duplicate_board = tmp.path().join("duplicate.kicad_pcb");
    let duplicate_before = flip_board(&[FLIP_FOOTPRINT, FLIP_FOOTPRINT], "\n");
    std::fs::write(&duplicate_board, &duplicate_before).unwrap();
    let duplicate = handle_flip_component(
        &json!({
            "board": duplicate_board.to_string_lossy(),
            "reference": "U1",
            "layer": "B.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    // A structured refusal naming the offending field, not a bubbled
    // `anyhow` the caller has to read prose out of.
    assert!(duplicate.is_error);
    let text = result_text(&duplicate);
    assert!(text.contains("invalid_argument"), "{text}");
    assert!(text.contains("\"field\":\"reference\""), "{text}");
    assert!(text.contains("more than once"), "{text}");
    assert_eq!(
        std::fs::read_to_string(duplicate_board).unwrap(),
        duplicate_before
    );
}

/// The board KiCad saved with two `REF**` mounting holes, and their
/// UUIDs, which KiCad's API reports as their KIIDs; the first is the one
/// in `board_only_shared_reference.ipc.bin`.
const SHARED_REFERENCE_BOARD: &str = include_str!(
    "../../../../../copperpour-ipc/tests/fixtures/board_only_shared_reference.kicad_pcb"
);
pub(crate) const SHARED_FIRST_UUID: &str = "5445eb98-9048-4c1b-8705-b478ce789fc4";
pub(crate) const SHARED_SECOND_UUID: &str = "df6ca34f-ba1b-40d0-939c-98e09a9466bc";

/// With KiCad closed, a shared reference is refused as `ambiguous_target`
/// naming both UUIDs, a stale `kiid` as `stale_target`, and `kiid` flips
/// that one footprint alone (#880).
#[tokio::test]
async fn closed_board_flip_refuses_a_shared_reference_and_flips_one_by_kiid() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("shared-reference.kicad_pcb");
    std::fs::write(&board, SHARED_REFERENCE_BOARD).unwrap();
    let flip = |kiid: Option<&str>| {
        let mut args = json!({
            "board": board.to_string_lossy(),
            "reference": "REF**",
            "layer": "B.Cu",
        });
        if let Some(kiid) = kiid {
            args["kiid"] = json!(kiid);
        }
        args
    };
    let layer_of = |board: &str, uuid: &str| {
        copperpour_sexp::parse_sexp(board)
            .unwrap()
            .find_all("footprint")
            .into_iter()
            .find(|footprint| footprint.find_str("uuid") == Some(uuid))
            .and_then(|footprint| footprint.find_str("layer"))
            .unwrap()
            .to_string()
    };

    let ambiguous = handle_flip_component(&flip(None), &test_ctx())
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&result_text(&ambiguous)).unwrap();
    assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
    assert_eq!(
        body["error"]["candidates"],
        json!([SHARED_FIRST_UUID, SHARED_SECOND_UUID]),
        "{body}"
    );
    assert!(result_text(&ambiguous).contains("pass kiid"), "{body}");

    let stale = handle_flip_component(&flip(Some("not-on-the-board")), &test_ctx())
        .await
        .unwrap();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&stale).as_deref(),
        Some("stale_target"),
        "{}",
        result_text(&stale)
    );
    let mut renamed = flip(Some(SHARED_SECOND_UUID));
    renamed["reference"] = json!("MH1");
    let renamed = handle_flip_component(&renamed, &test_ctx()).await.unwrap();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&renamed).as_deref(),
        Some("stale_target"),
        "{}",
        result_text(&renamed)
    );
    assert!(
        result_text(&renamed).contains("REF**"),
        "{}",
        result_text(&renamed)
    );
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        SHARED_REFERENCE_BOARD
    );

    let pinned = handle_flip_component(&flip(Some(SHARED_SECOND_UUID)), &test_ctx())
        .await
        .unwrap();
    assert!(!pinned.is_error, "{}", result_text(&pinned));
    let written = std::fs::read_to_string(&board).unwrap();
    assert_eq!(layer_of(&written, SHARED_SECOND_UUID), "B.Cu");
    assert_eq!(layer_of(&written, SHARED_FIRST_UUID), "F.Cu");
}

/// KiCad reads a footprint's `tstamp` as its KIID, so `kiid` finds it in
/// an older file too. KiCad 10 writes `uuid`, so the board is varied
/// inline to the older form.
#[test]
fn closed_board_flip_reads_a_footprints_tstamp_as_its_kiid() {
    let older = SHARED_REFERENCE_BOARD.replace(
        &format!("(uuid \"{SHARED_SECOND_UUID}\")"),
        &format!("(tstamp \"{SHARED_SECOND_UUID}\")"),
    );
    assert_ne!(older, SHARED_REFERENCE_BOARD);
    let (flipped, changed) = prepare_closed_board_footprint_side(
        &older,
        "REF**",
        Some(SHARED_SECOND_UUID),
        "B.Cu",
        FootprintLocks::Include,
    )
    .unwrap();
    assert!(changed);
    let layers: Vec<_> = copperpour_sexp::parse_sexp(&flipped)
        .unwrap()
        .find_all("footprint")
        .into_iter()
        .map(|footprint| footprint.find_str("layer").unwrap().to_string())
        .collect();
    assert_eq!(layers, ["F.Cu", "B.Cu"]);
}

/// Two footprints with one UUID, which KiCad never writes, leave `kiid`
/// nothing to choose by: the board is refused as malformed. The board is
/// varied inline for it.
#[test]
fn closed_board_flip_refuses_a_kiid_two_footprints_carry() {
    let twice = SHARED_REFERENCE_BOARD.replace(SHARED_SECOND_UUID, SHARED_FIRST_UUID);
    assert!(matches!(
        prepare_closed_board_footprint_side(&twice, "REF**", Some(SHARED_FIRST_UUID), "B.Cu", FootprintLocks::Include),
        Err(ClosedBoardError::Unusable(reason)) if reason.contains("2 footprints")
    ));
}

/// `kiid` must be a non-empty string, on flip and find alike.
#[tokio::test]
async fn flip_and_find_refuse_a_kiid_that_is_not_a_non_empty_string() {
    for kiid in [json!(5), json!(" ")] {
        let flip = handle_flip_component(
            &json!({"board": "x.kicad_pcb", "reference": "U1", "layer": "B.Cu", "kiid": kiid}),
            &test_ctx(),
        )
        .await
        .unwrap();
        let find = handle_find_component(
            &json!({"board": "x.kicad_pcb", "reference": "U1", "kiid": kiid}),
            &test_ctx(),
        )
        .await
        .unwrap();
        for result in [flip, find] {
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("invalid_argument"),
                "{kiid}: {}",
                result_text(&result)
            );
            assert!(result_text(&result).contains("kiid"), "{kiid}");
        }
    }
}

#[tokio::test]
async fn closed_board_flip_preserves_crlf_line_endings() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("crlf.kicad_pcb");
    let before = flip_board(&[FLIP_FOOTPRINT], "\r\n");
    std::fs::write(&board, &before).unwrap();

    let result = handle_flip_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "layer": "B.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let written = std::fs::read_to_string(board).unwrap();
    assert_eq!(
        written
            .match_indices('\n')
            .filter(|(index, _)| *index == 0 || written.as_bytes()[index - 1] != b'\r')
            .count(),
        0,
        "{written:?}"
    );
}

#[test]
fn stale_closed_board_flip_is_rejected_without_overwriting_newer_content() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("stale-flip.kicad_pcb");
    let expected = flip_board(&[FLIP_FOOTPRINT], "\n");
    let (replacement, changed) =
        prepare_closed_board_footprint_side(&expected, "U1", None, "B.Cu", FootprintLocks::Include)
            .unwrap();
    assert!(changed);
    let newer = expected.replace("(net 0 \"\")", "(net 0 \"\")\n  (net 1 \"GND\")");
    std::fs::write(&board, &newer).unwrap();

    let error = persist_board_replacement(&board, &expected, &replacement)
        .expect_err("a stale flip source must conflict");

    assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
    assert_eq!(std::fs::read_to_string(board).unwrap(), newer);
}

#[tokio::test]
async fn unsupported_flip_geometry_returns_zero_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("unsupported.kicad_pcb");
    let custom = FLIP_FOOTPRINT.replace("roundrect (at 2 3 50)", "custom (at 2 3 50)");
    let before = flip_board(&[&custom], "\n");
    std::fs::write(&board, &before).unwrap();

    let refusal = handle_flip_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "layer": "B.Cu",
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(
        refusal.is_error,
        "unsupported pad geometry must fail closed"
    );
    let text = result_text(&refusal);
    assert!(text.contains("custom pads"), "{text}");
    assert!(text.contains("not modified"), "{text}");
    // The board is valid; only the flip is missing (#1901).
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["kind"], "plan_blocked", "{text}");
    assert_eq!(std::fs::read_to_string(board).unwrap(), before);
}

/// KiCad writes a polygon side that is an arc as `(arc …)` among its points
/// (ROT1 of this KiCad-saved board), which the closed-board flip does not mirror.
#[tokio::test]
async fn a_polygon_with_an_arc_is_a_blocked_flip() {
    let before = include_str!(
        "../../../../../copperpour-core/tests/fixtures/specctra_outline_turned_footprints.kicad_pcb"
    );
    let (_dir, board) =
        copperpour_tool_api::test_support::temp_file("polygon-arc.kicad_pcb", before);
    let (is_error, body, _) = crate::test_support::served_tool(
        "flip_component",
        json!({ "board": board, "reference": "ROT1", "layer": "B.Cu" }),
    )
    .await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert_eq!(body["error"]["operation"], "flip_component", "{body:#}");
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("unsupported point block 'arc'"),
        "{message}"
    );
    assert_eq!(std::fs::read_to_string(board).unwrap(), before);
}

const INNER_FRONT: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/inner_layer_flip_front.kicad_pcb");
const INNER_BACK: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/inner_layer_flip_back.kicad_pcb");
const INNER_MISSING: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/inner_layer_flip_missing.kicad_pcb"
);

/// Every `(layer …)`/`(layers …)` in footprint `reference`, keyed by the
/// uuid of the item that carries it.
fn layers_by_uuid(board: &str, reference: &str) -> BTreeMap<String, Vec<String>> {
    fn walk(node: &copperpour_sexp::SexpNode, out: &mut BTreeMap<String, Vec<String>>) {
        let children = node.children().unwrap_or_default();
        let uuid = node.find("uuid").and_then(|uuid| uuid.get(1)?.as_str());
        for child in children {
            if matches!(child.head(), Some("layer" | "layers")) {
                if let Some(uuid) = uuid {
                    out.entry(uuid.to_string()).or_default().extend(
                        child.children().unwrap()[1..]
                            .iter()
                            .filter_map(|name| name.as_str().map(str::to_string)),
                    );
                }
            } else {
                walk(child, out);
            }
        }
    }
    let root = copperpour_sexp::parse_sexp(board).unwrap();
    let footprint = root
        .find_all("footprint")
        .into_iter()
        .find(|footprint| footprint_reference_str(footprint) == Some(reference))
        .unwrap();
    let mut out = BTreeMap::new();
    walk(footprint, &mut out);
    out
}

fn footprint_text<'a>(board: &'a str, reference: &str) -> &'a str {
    direct_children_with_tags(board, "kicad_pcb")
        .unwrap()
        .into_iter()
        .filter(|(_, _, tag)| tag == "footprint")
        .map(|(start, end, _)| &board[start..end])
        .find(|block| {
            footprint_reference_str(&copperpour_sexp::parse_sexp(block).unwrap()) == Some(reference)
        })
        .unwrap()
}

async fn served_flip(board: &Path, layer: &str) -> (bool, String) {
    served_flip_of(board, "NT1", layer).await
}

async fn served_flip_of(board: &Path, reference: &str, layer: &str) -> (bool, String) {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 831,
            "method": "tools/call",
            "params": {
                "name": "flip_component",
                "arguments": { "board": board.to_string_lossy(), "reference": reference, "layer": layer }
            }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    (
        result["isError"] == json!(true),
        result["content"][0]["text"].as_str().unwrap().to_string(),
    )
}

/// #831: on eight copper layers an In2.Cu pad lands on In5.Cu, as KiCad's
/// own flip of the same board puts it, and flipping back restores In2.Cu.
#[tokio::test]
async fn flip_mirrors_inner_copper_through_the_board_stack() {
    let (front, kicad_back) = (INNER_FRONT, INNER_BACK);
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("inner.kicad_pcb");
    std::fs::write(&board, front).unwrap();

    let (is_error, text) = served_flip(&board, "B.Cu").await;
    assert!(!is_error, "{text}");
    let back = std::fs::read_to_string(&board).unwrap();
    let flipped = layers_by_uuid(&back, "NT1");
    assert_eq!(flipped, layers_by_uuid(kicad_back, "NT1"));
    assert_eq!(
        flipped
            .values()
            .flatten()
            .filter(|l| *l == "In5.Cu")
            .count(),
        4,
        "the copper fill and three pads move to In5.Cu"
    );
    assert_eq!(footprint_text(&back, "R1"), footprint_text(front, "R1"));

    let (is_error, text) = served_flip(&board, "F.Cu").await;
    assert!(!is_error, "{text}");
    // The tree, not the bytes: removing `justify` leaves a stray space.
    assert_eq!(
        copperpour_sexp::parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap(),
        copperpour_sexp::parse_sexp(front).unwrap()
    );
}

/// KiCad keeps an In5.Cu pad when a board drops to four copper layers.
/// Its own flip would clamp that pad to In1.Cu; this one refuses.
#[tokio::test]
async fn flip_refuses_an_inner_layer_the_board_lacks() {
    let before = INNER_MISSING;
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("missing.kicad_pcb");
    std::fs::write(&board, before).unwrap();

    let (is_error, text) = served_flip(&board, "F.Cu").await;

    assert!(is_error, "{text}");
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert_eq!(body["error"]["operation"], "flip_component");
    let reason = body["error"]["reasons"][0].as_str().unwrap();
    assert!(
        reason.contains("NT1") && reason.contains("In5.Cu") && reason.contains("4-copper"),
        "{reason}"
    );
    assert_eq!(std::fs::read_to_string(board).unwrap(), before);
}

/// KiCad's flip moves a custom padstack's In2.Cu entry to In5.Cu; this
/// path does not rewrite padstacks, so it refuses.
#[tokio::test]
async fn flip_refuses_a_per_layer_padstack() {
    let before = include_str!(
        "../../../../../copperpour-core/tests/fixtures/inner_layer_flip_padstack.kicad_pcb"
    );
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("padstack.kicad_pcb");
    std::fs::write(&board, before).unwrap();

    let result = handle_flip_component(
        &json!({ "board": board.to_string_lossy(), "reference": "J1", "layer": "B.Cu" }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert!(result_text(&result).contains("per-layer padstacks"));
    assert_eq!(std::fs::read_to_string(board).unwrap(), before);
}

#[test]
fn flip_refuses_an_irregular_or_repeated_layer_table() {
    let irregular = flip_board(&[FLIP_FOOTPRINT], "\n").replace(
        "(net 0 \"\")",
        "(layers (0 \"F.Cu\" signal) (6 \"In2.Cu\" signal) (2 \"B.Cu\" signal))\n  (net 0 \"\")",
    );
    let error = prepare_closed_board_footprint_side(
        &irregular,
        "U1",
        None,
        "B.Cu",
        FootprintLocks::Include,
    )
    .unwrap_err();
    let result = error.into_result(Path::new("board.kicad_pcb")).unwrap();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("plan_blocked")
    );
    assert!(
        result_text(&result).contains("In2.Cu"),
        "{}",
        result_text(&result)
    );

    let repeated = flip_board(&[FLIP_FOOTPRINT], "\n").replace(
        "(net 0 \"\")",
        "(layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal))\n  \
         (layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal))\n  (net 0 \"\")",
    );
    assert!(matches!(
        prepare_closed_board_footprint_side(&repeated, "U1", None, "B.Cu", FootprintLocks::Include),
        Err(ClosedBoardError::Unusable(reason)) if reason.contains("more than one")
    ));
}

/// KiCad 10.99's `(transform ...)` root flips and moves exactly as `(at ...)` does (#74).
#[test]
fn transform_placed_footprints_flip_and_move_like_at_placed_ones() {
    let nightly = FLIP_FOOTPRINT.replacen(
        "(at 10 20 30)",
        "(transform (translate 10 20) (rotate 30) (scale 1 1))",
        1,
    );
    assert_ne!(nightly, FLIP_FOOTPRINT);
    let as_at = |text: String, x: f64, y: f64, rotation: f64| {
        let transform = super::super::footprint_data::format_transform(x, y, rotation);
        assert!(text.contains(&transform), "{text}");
        text.replacen(&transform, &format_at(x, y, rotation), 1)
    };

    let flipped = flip_footprint_block(&nightly, two_layers()).unwrap();
    assert_eq!(
        as_at(flipped, 10.0, 20.0, -30.0),
        flip_footprint_block(FLIP_FOOTPRINT, two_layers()).unwrap()
    );

    let set = FootprintPlacementUpdate::Set {
        x: 15.0,
        y: 25.0,
        rotation: 120.0,
    };
    let placed = super::super::closed_board::update_footprint_placement(&nightly, set).unwrap();
    assert_eq!(
        as_at(placed, 15.0, 25.0, 120.0),
        super::super::closed_board::update_footprint_placement(FLIP_FOOTPRINT, set).unwrap()
    );

    let scaled = nightly.replacen("(scale 1 1)", "(scale -1 1)", 1);
    assert!(flip_footprint_block(&scaled, two_layers()).is_err());
    assert!(super::super::closed_board::update_footprint_placement(&scaled, set).is_err());
}

const MASKED_FRONT: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/masked_copper_flip_front.kicad_pcb"
);
const MASKED_BACK: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/masked_copper_flip_back.kicad_pcb");

/// Each `(solder_mask_margin …)` in footprint `reference`, keyed by the uuid
/// of the graphic that carries it.
fn mask_margins_by_uuid(board: &str, reference: &str) -> BTreeMap<String, f64> {
    let root = copperpour_sexp::parse_sexp(footprint_text(board, reference)).unwrap();
    root.children()
        .unwrap()
        .iter()
        .filter_map(|graphic| {
            let margin = graphic.find_f64("solder_mask_margin")?;
            let uuid = graphic.find("uuid")?.get(1)?.as_str()?;
            Some((uuid.to_string(), margin))
        })
        .collect()
}

/// #1187: copper whose solder mask is open, `(layers "F.Cu" "F.Mask")`, moves
/// to the other side with its mask and keeps its own margin, as KiCad's own
/// flip of the same board does; flipping back restores the board.
#[tokio::test]
async fn flip_moves_masked_copper_with_its_mask() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("masked.kicad_pcb");
    std::fs::write(&board, MASKED_FRONT).unwrap();

    let (is_error, text) = served_flip_of(&board, "TP1", "B.Cu").await;
    assert!(!is_error, "{text}");
    let back = std::fs::read_to_string(&board).unwrap();
    let flipped = layers_by_uuid(&back, "TP1");
    assert_eq!(flipped, layers_by_uuid(MASKED_BACK, "TP1"));
    let masked = flipped
        .values()
        .filter(|layers| layers.iter().any(|layer| layer.ends_with(".Mask")))
        .count();
    assert_eq!(masked, 5, "four masked graphics and the pad: {flipped:?}");
    assert_eq!(
        mask_margins_by_uuid(&back, "TP1"),
        mask_margins_by_uuid(MASKED_BACK, "TP1")
    );
    assert_eq!(mask_margins_by_uuid(&back, "TP1").len(), 2);

    let (is_error, text) = served_flip_of(&board, "TP1", "F.Cu").await;
    assert!(!is_error, "{text}");
    assert_eq!(
        copperpour_sexp::parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap(),
        copperpour_sexp::parse_sexp(MASKED_FRONT).unwrap()
    );
}

/// A layer list KiCad never writes for a graphic, a graphic with both
/// clauses, or one that repeats its `layers`, is refused by name and the board
/// is left as it was.
#[tokio::test]
async fn flip_refuses_a_graphic_layer_list_kicad_does_not_write() {
    let masked = "(layers \"F.Cu\" \"F.Mask\")\r\n\t\t\t(solder_mask_margin 0.02)";
    assert_eq!(MASKED_FRONT.matches(masked).count(), 1);
    for (broken, reason) in [
        (
            "(layers \"F.Cu\" \"B.Mask\")\r\n\t\t\t(solder_mask_margin 0.02)".to_string(),
            "fp_rect: graphic layers (\\\"F.Cu\\\" \\\"B.Mask\\\") are not an outer copper layer \
             with its solder mask",
        ),
        (
            format!("{masked}\r\n\t\t\t(layer \"F.Cu\")"),
            "fp_rect: graphic has both a layer and a layers clause",
        ),
        // KiCad's parser would keep the last `layers`, the flip the first.
        (
            format!("{masked}\r\n\t\t\t(layers \"B.Cu\" \"B.Mask\")"),
            "fp_rect: graphic repeats its layers clause",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let board = tmp.path().join("broken.kicad_pcb");
        let before = MASKED_FRONT.replacen(masked, &broken, 1);
        std::fs::write(&board, &before).unwrap();

        let (is_error, text) = served_flip_of(&board, "TP1", "B.Cu").await;

        assert!(is_error, "{text}");
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["error"]["kind"], "malformed_file", "{text}");
        assert!(text.contains(reason), "{reason}: {text}");
        assert_eq!(std::fs::read_to_string(board).unwrap(), before);
    }
}
