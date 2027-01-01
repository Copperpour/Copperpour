//! What [`KiCadIpcClient::check_generated_vias_in`] does with each answer of
//! KiCad (#1897). No KiCad required.

use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::{MalformedReply, PreflightRefusal, builders};
use kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode, commands};

use crate::mock_kicad::{reply_with, spawn_mock};

const AREA: &str = r#"(kicad_pcb (generated (uuid "area-1") (type via_stitch) (members "via-1")))"#;

fn check(major: u32, saved: ApiResponse) -> anyhow::Result<()> {
    let server = spawn_mock(move |request| {
        let command = request.message.expect("a command");
        if command.type_url.ends_with("SaveDocumentToString") {
            assert!(major >= 11, "KiCad 10 has no stitching areas to ask for");
            return Some(saved.clone());
        }
        let version = Some(kiapi::common::types::KiCadVersion {
            major,
            ..Default::default()
        });
        Some(reply_with(builders::pack_any(
            &commands::GetVersionResponse { version },
            "kiapi.common.commands.GetVersionResponse",
        )))
    });
    KiCadIpcClient::new(&server.url)
        .check_generated_vias_in(&Default::default(), &["via-1".to_string()])
}

fn text(contents: &str) -> ApiResponse {
    reply_with(builders::pack_any(
        &commands::SavedDocumentResponse {
            document: None,
            contents: contents.to_string(),
        },
        "kiapi.common.commands.SavedDocumentResponse",
    ))
}

#[test]
fn a_via_is_let_through_only_when_no_area_is_known_to_hold_it() {
    // Without a via there is nothing to ask KiCad.
    KiCadIpcClient::new("ipc:///nonexistent/kicad.sock")
        .check_generated_vias_in(&Default::default(), &[])
        .unwrap();
    check(10, text(AREA)).unwrap();
    check(11, text("(kicad_pcb)")).unwrap();
    check(11, text(&AREA.replace("via-1", "via-2"))).unwrap();
    // A tuning pattern has members too, and no refill makes them again.
    let beside_an_area = r#"(kicad_pcb
        (generated (uuid "area-1") (type via_stitch) (members "via-2"))
        (generated (uuid "tuning-1") (type tuning_pattern) (members "via-1")))"#;
    check(11, text(beside_an_area)).unwrap();

    let busy = ApiResponse {
        status: Some(ApiResponseStatus {
            status: ApiStatusCode::AsBusy as i32,
            error_message: String::new(),
        }),
        ..Default::default()
    };
    for (saved, because) in [
        (text(AREA), "stitching area(s) area-1: via-1"),
        (text("(kicad_pcb (type via_stitch)"), "cannot be read"),
        (busy, "cannot read whether"),
    ] {
        let error = check(11, saved).unwrap_err();
        let refusal = PreflightRefusal::from_error(&error).unwrap();
        assert!(refusal.reason.contains(because), "{refusal:?}");
    }

    // A reply without a status is a fault to report, not a refusal.
    let error = check(11, ApiResponse::default()).unwrap_err();
    assert!(error.is::<MalformedReply>(), "{error:#}");
    assert!(PreflightRefusal::from_error(&error).is_none());
}
