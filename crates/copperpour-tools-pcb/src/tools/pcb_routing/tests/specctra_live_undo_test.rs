//! Manual live acceptance gate for the final #337 undo boundary.
//! KiCad IPC can create a named commit but exposes no command that invokes the
//! editor's Undo action. This test therefore performs the complete import,
//! proves that routing appeared, and then waits for the operator to press
//! Ctrl+Z once in PCB Editor. It passes only when the exact pre-import IPC
//! snapshot returns. The UI action is test evidence; Copperpour's runtime remains
//! IPC-only.
use super::*;
// The live undo test routes through Freerouting (#210).
#[cfg(feature = "freerouting")]
use {
    crate::router::ToolRouter,
    crate::tools::ServerConfig,
    std::sync::Arc,
    std::time::{Duration, Instant},
};

#[cfg(feature = "freerouting")]
fn response_json(result: &CallToolResult) -> serde_json::Value {
    match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => {
            serde_json::from_str(text).expect("handler returned JSON text")
        }
        other => panic!("expected text content, got {other:?}"),
    }
}

#[test]
fn created_route_items_must_return_unique_kicad_ids() {
    use copperpour_ipc::proto::kiapi::board::types::{Track, Via};
    use copperpour_ipc::proto::kiapi::common::types::Kiid;

    let track = Track {
        id: Some(Kiid {
            value: "track-id".into(),
        }),
        ..Default::default()
    };
    let via = Via {
        id: Some(Kiid {
            value: "via-id".into(),
        }),
        ..Default::default()
    };
    let items = vec![
        copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track"),
        copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via"),
    ];
    assert_eq!(
        created_route_item_ids(&items).unwrap(),
        ["track-id", "via-id"]
    );

    let duplicate = vec![items[0].clone(), items[0].clone()];
    assert!(created_route_item_ids(&duplicate)
        .unwrap_err()
        .to_string()
        .contains("duplicate"));
}

#[tokio::test]
#[ignore = "requires a disposable locked fixture open in KiCad and one manual Ctrl+Z"]
#[cfg(feature = "freerouting")]
async fn one_undo_restores_the_exact_pre_import_board_snapshot() {
    let board = std::path::PathBuf::from(
        crate::app_dirs::env_var("LIVE_SPECCTRA_BOARD")
            .expect("set COPPERPOUR_LIVE_SPECCTRA_BOARD to the disposable open board"),
    )
    .canonicalize()
    .expect("resolve disposable board");
    let ipc_address = std::env::var("KICAD_API_SOCKET")
        .expect("set KICAD_API_SOCKET to the PCB Editor IPC endpoint");
    let kicad_cli = std::env::var("KICAD_CLI_PATH").unwrap_or_else(|_| "kicad-cli".into());
    let freerouting_jar =
        std::path::PathBuf::from(std::env::var_os("FREEROUTING_JAR").expect("set FREEROUTING_JAR"));
    let client = copperpour_ipc::KiCadIpcClient::new(&ipc_address);
    let document = client.find_open_board(&board).expect("find open board");
    let before = client
        .save_document_to_string_in(document.clone())
        .expect("capture board before import");
    let rules = client
        .get_effective_routing_rules_in(document.clone())
        .expect("capture routing rules");
    let export = crate::specctra::export_dsn(&board, &before, &rules)
        .expect("export locked-routing fixture");

    let temp = tempfile::tempdir().expect("create output directory");
    let dsn = temp.path().join("board.dsn");
    let manifest = temp.path().join("board.dsn.copperpour.json");
    let ses = temp.path().join("board.ses");
    let candidate = temp.path().join("board.freerouted.kicad_pcb");
    std::fs::write(&dsn, export.dsn).expect("write deterministic DSN");
    std::fs::write(&manifest, export.manifest).expect("write reverse manifest");
    crate::autorouting::freerouting::mcp::route_local(
        &freerouting_jar,
        &dsn,
        &ses,
        &crate::autorouting::freerouting::mcp::RouteSettings {
            max_passes: Some(20),
            optimizer_enabled: Some(false),
            job_timeout_seconds: Some(120),
            optimize_seconds: None,
            optimizer_max_passes: None,
            optimizer_improvement_threshold: None,
            plane_nets: None,
            plane_as_obstacle: None,
            router_settings: None,
            poll_interval: Duration::from_secs(2),
            overall_timeout: Duration::from_secs(180),
        },
        &serde_json::Map::new(),
    )
    .await
    .expect("route deterministic DSN through local Freerouting MCP");
    let ctx = ToolContext::<crate::tools::Standalone>::new(
        ServerConfig {
            kicad_cli,
            kicad_binary: String::new(),
            ipc_address: ipc_address.clone(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    );
    let result = handle_apply_specctra_ses(
        &json!({
            "board": board,
            "ses_path": ses,
            "manifest_path": manifest,
            "candidate_output_path": candidate
        }),
        &ctx,
    )
    .await
    .expect("apply handler returned");
    assert!(!result.is_error, "{}", response_json(&result));
    let body = response_json(&result);
    assert_eq!(body["success"], true);
    assert_eq!(body["undo_description"], "Import Freerouting SES");
    assert!(body["created_count"].as_u64().unwrap_or(0) > 0);

    let after = client
        .save_document_to_string_in(document.clone())
        .expect("capture board after import");
    assert_ne!(after, before, "import created no observable board change");
    eprintln!("LIVE_UNDO_READY: press Ctrl+Z once in PCB Editor");

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let observed = client
            .save_document_to_string_in(document.clone())
            .expect("observe board while waiting for undo");
        if observed == before {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "one Ctrl+Z did not restore the exact pre-import IPC snapshot within 60 seconds"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}
