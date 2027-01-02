//! The `.kicad_pro` writers while KiCad holds the board (#791) or the
//! project (#804).
//!
//! Saving the board in KiCad rewrites the project file from KiCad's own copy.
//! So `set_design_rules`, `create_netclass` and `assign_net_to_class` must not
//! write while KiCad holds the board: the write would be reported and then
//! reverted. Measured on KiCad 10.0.5 before the fix: all three reported
//! success, and `run_drc` with `sync_live_board` then put every value back.
//! `create_netclass` now sets its class in the project KiCad holds instead;
//! `netclass_tests` in `copperpour-tools-pcb` covers that road.
//! `set_design_rules` now sets live rules over KiCad 11 IPC and refuses
//! KiCad 10 open boards with `conflict`; `design_rules_live_tests` in
//! `copperpour-tools-pcb` covers both.
//!
//! Eeschema rewrites the project file on save as well, and holds no board, so
//! the writers also refuse while a KiCad program holds the project lock,
//! `~<project>.kicad_pro.lck`. Measured on KiCad 10.0.5: pcbnew, Eeschema and
//! the project manager each create it, and an Eeschema save reverted all three
//! #791 writers' values.
//!
//! Driven through served `tools/call`, so dispatch, schema and handler are all
//! under test. The project is the KiCad-written placement fixture
//! (`copperpour-sexp/tests/fixtures/placement/`).

use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::CallToolResult;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_boards;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const FIXTURE_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../copperpour-sexp/tests/fixtures/placement"
);

/// A copy of the fixture project, kept alive for the test's duration.
pub(super) struct Project {
    _dir: tempfile::TempDir,
    pub(super) board: PathBuf,
    pub(super) project_file: PathBuf,
}

pub(super) fn project() -> Project {
    let dir = tempfile::tempdir().unwrap();
    for extension in ["kicad_pcb", "kicad_pro"] {
        std::fs::copy(
            Path::new(FIXTURE_DIR).join(format!("placement_fixture.{extension}")),
            dir.path().join(format!("placement_fixture.{extension}")),
        )
        .unwrap();
    }
    Project {
        board: dir.path().join("placement_fixture.kicad_pcb"),
        project_file: dir.path().join("placement_fixture.kicad_pro"),
        _dir: dir,
    }
}

pub(super) async fn handler_talking_to(address: &str) -> McpHandler {
    McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: address.to_string(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds")
}

pub(super) async fn call(
    handler: &McpHandler,
    tool: &str,
    board: &Path,
    arguments: &Value,
) -> CallToolResult {
    let mut arguments = arguments.clone();
    arguments["board"] = json!(board.to_string_lossy());
    served_call(handler, tool, arguments).await
}

pub(super) use crate::test_support::served_call;
pub(super) use copperpour_tool_api::test_support::text_of;

/// Arguments that change something the fixture's project file does not
/// already hold (its rules say 0.2, it has only `Default`, and no net is
/// assigned), so a write that happened would show in the file.
fn arguments_for(tool: &str) -> Value {
    match tool {
        "set_design_rules" => json!({ "min_trace_width": 0.35 }),
        "create_netclass" => json!({ "name": "Power", "trace_width": 0.5 }),
        "assign_net_to_class" => json!({ "net_name": "VCC", "netclass": "Default" }),
        // The fixture's palette is empty, so any list is a change.
        "set_predefined_sizes" => json!({ "track_widths": [0.3] }),
        // A class `project_for` adds.
        "delete_netclass" => json!({ "name": "Power" }),
        "add_drc_exclusion" => json!({
            "rule": "clearance",
            "description": "Clearance violation",
            "item_uuids": ["0e2937a2-3a1d-4500-820f-66413c730b12"],
            "comment": "reviewed"
        }),
        "remove_drc_exclusion" => json!({ "exclusion": {} }),
        // An apply; `planned` gives it the revision of its dry run.
        "set_solder_mask_settings" => json!({
            "mask_to_copper_clearance_mm": 0.15,
            "dry_run": false,
            "expected_plan_revision": "sha256:0",
        }),
        "set_tuning_profile" => json!({
            "name": "New", "type": "single",
            "layers": [{ "layer": "F.Cu", "delay_ps_per_mm": 7.0 }]
        }),
        // A profile `project_for` adds.
        "delete_tuning_profile" => json!({ "name": "USB" }),
        other => panic!("no arguments for {other}"),
    }
}

/// `arguments_for`, with the revision of a dry run for the tool that applies
/// only a planned change.
async fn planned(handler: &McpHandler, tool: &str, board: &Path) -> Value {
    let mut arguments = arguments_for(tool);
    if arguments.get("expected_plan_revision").is_some() {
        let mut dry_run = arguments.clone();
        dry_run["dry_run"] = json!(true);
        let plan = call(handler, tool, board, &dry_run).await;
        arguments["expected_plan_revision"] = body_of(&plan)["plan_revision"].clone();
    }
    arguments
}

/// The fixture project, holding what `tool`'s arguments act on: it has only
/// `Default` and no tuning profile, so each delete is given one to delete.
fn project_for(tool: &str) -> Project {
    let project = project();
    if tool == "delete_netclass" {
        let mut settings: Value =
            serde_json::from_str(&std::fs::read_to_string(&project.project_file).unwrap()).unwrap();
        settings["net_settings"]["classes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": "Power", "priority": 0 }));
        std::fs::write(
            &project.project_file,
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();
    }
    if tool == "delete_tuning_profile" {
        let mut settings: Value =
            serde_json::from_str(&std::fs::read_to_string(&project.project_file).unwrap()).unwrap();
        let saved: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/tuning_profiles_kicad10.kicad_pro"
        ))
        .unwrap();
        settings["tuning_profiles"] = saved["tuning_profiles"].clone();
        std::fs::write(
            &project.project_file,
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();
    }
    project
}

/// KiCad holds this very board: the tool refuses, and neither the project
/// file nor the board changes by a byte.
async fn assert_refused_while_kicad_holds_the_board(tool: &str) {
    let project = project_for(tool);
    let project_before = std::fs::read(&project.project_file).unwrap();
    let board_before = std::fs::read(&project.board).unwrap();
    let kicad = spawn_kicad_holding_boards(&[&project.board], |_| None);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(&handler, tool, &project.board, &arguments_for(tool)).await;

    assert!(
        result.is_error,
        "{tool} must refuse while KiCad holds the board: {}",
        text_of(&result)
    );
    assert!(
        text_of(&result).contains("currently holds this board open"),
        "{tool} must say why it refused: {}",
        text_of(&result)
    );
    assert_eq!(
        std::fs::read(&project.project_file).unwrap(),
        project_before,
        "{tool} wrote the project file while KiCad held the board"
    );
    assert_eq!(std::fs::read(&project.board).unwrap(), board_before);
}

#[tokio::test]
async fn assign_net_to_class_refuses_while_kicad_holds_the_board() {
    assert_refused_while_kicad_holds_the_board("assign_net_to_class").await;
}

#[tokio::test]
async fn delete_netclass_refuses_while_kicad_holds_the_board() {
    assert_refused_while_kicad_holds_the_board("delete_netclass").await;
}

#[tokio::test]
async fn drc_exclusion_edits_refuse_while_kicad_holds_the_board() {
    assert_refused_while_kicad_holds_the_board("add_drc_exclusion").await;
    assert_refused_while_kicad_holds_the_board("remove_drc_exclusion").await;
}

#[tokio::test]
async fn set_tuning_profile_refuses_while_kicad_holds_the_board() {
    assert_refused_while_kicad_holds_the_board("set_tuning_profile").await;
}

#[tokio::test]
async fn delete_tuning_profile_refuses_while_kicad_holds_the_board() {
    assert_refused_while_kicad_holds_the_board("delete_tuning_profile").await;
}

/// The control: a KiCad holding some other board does not own this project
/// file, so each writer still writes, and the file says so.
#[tokio::test]
async fn each_writer_still_writes_while_kicad_holds_a_different_board() {
    let elsewhere = tempfile::tempdir().unwrap();
    let other_board = elsewhere.path().join("other.kicad_pcb");
    std::fs::copy(
        Path::new(FIXTURE_DIR).join("placement_fixture.kicad_pcb"),
        &other_board,
    )
    .unwrap();

    for tool in [
        "set_design_rules",
        "create_netclass",
        "assign_net_to_class",
        "delete_netclass",
        "set_tuning_profile",
        "delete_tuning_profile",
    ] {
        let project = project_for(tool);
        let kicad = spawn_kicad_holding_boards(&[&other_board], |_| None);
        let handler = handler_talking_to(kicad.address()).await;

        let result = call(&handler, tool, &project.board, &arguments_for(tool)).await;
        assert!(!result.is_error, "{tool}: {}", text_of(&result));

        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&project.project_file).unwrap()).unwrap();
        let net_settings = &written["net_settings"];
        match tool {
            "set_design_rules" => assert_eq!(
                written["board"]["design_settings"]["rules"]["min_track_width"],
                json!(0.35)
            ),
            "create_netclass" => {
                assert!(net_settings["classes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|class| class["name"] == "Power" && class["track_width"] == json!(0.5)))
            }
            "assign_net_to_class" => assert_eq!(
                net_settings["netclass_patterns"],
                json!([{ "netclass": "Default", "pattern": "VCC" }])
            ),
            "delete_netclass" => assert!(
                !net_settings["classes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|class| class["name"] == "Power")
            ),
            "set_tuning_profile" | "delete_tuning_profile" => {
                let profiles = &written["tuning_profiles"]["tuning_profiles_impedance_geometric"];
                assert_eq!(
                    profiles.as_array().unwrap().len(),
                    usize::from(tool == "set_tuning_profile")
                );
            }
            _ => unreachable!(),
        }
    }
}

/// Every tool that writes the board's project file, but for the two that edit
/// DRC exclusions, which first need a KiCad 11 kicad-cli.
const PROJECT_FILE_WRITERS: [&str; 8] = [
    "set_design_rules",
    "set_predefined_sizes",
    "create_netclass",
    "assign_net_to_class",
    "delete_netclass",
    "set_solder_mask_settings",
    "set_tuning_profile",
    "delete_tuning_profile",
];

/// KiCad's project lock, where pcbnew, Eeschema and the project manager each
/// create it. Its contents name a host and user; only its presence is read.
fn lock_project(project: &Project) -> PathBuf {
    let lock = project
        .project_file
        .with_file_name("~placement_fixture.kicad_pro.lck");
    std::fs::write(&lock, r#"{"hostname":"HOST","username":"user"}"#).unwrap();
    lock
}

pub(super) use copperpour_tool_api::test_support::result_json as body_of;

/// No KiCad answers over IPC, as when only Eeschema or the project manager is
/// running, but a KiCad program holds the project: the tool refuses, names
/// the lock, and the project file does not change by a byte.
async fn assert_refused_while_kicad_holds_the_project(tool: &str) {
    let project = project_for(tool);
    let lock = lock_project(&project);
    let before = std::fs::read(&project.project_file).unwrap();
    let handler = handler_talking_to("").await;

    let result = call(&handler, tool, &project.board, &arguments_for(tool)).await;

    assert!(result.is_error, "{tool}: {}", text_of(&result));
    let body = body_of(&result);
    assert_eq!(
        body["error"]["kind"], "unsafe_file_fallback",
        "{tool}: {body}"
    );
    assert_eq!(
        body["error"]["reason"], "kicad_project_lock_present",
        "{tool}: {body}"
    );
    assert_eq!(
        body["error"]["path"],
        project.project_file.display().to_string(),
        "{tool}: {body}"
    );
    let message = body["message"].as_str().unwrap();
    let lock_name = lock.file_name().unwrap().to_string_lossy();
    assert!(
        message.contains(lock_name.as_ref()),
        "{tool} must name the lock: {message}"
    );
    assert_eq!(
        std::fs::read(&project.project_file).unwrap(),
        before,
        "{tool} wrote the project file while KiCad held the project"
    );
}

#[tokio::test]
async fn set_design_rules_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("set_design_rules").await;
}

#[tokio::test]
async fn set_predefined_sizes_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("set_predefined_sizes").await;
}

#[tokio::test]
async fn create_netclass_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("create_netclass").await;
}

#[tokio::test]
async fn assign_net_to_class_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("assign_net_to_class").await;
}

#[tokio::test]
async fn delete_netclass_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("delete_netclass").await;
}

#[tokio::test]
async fn drc_exclusion_edits_refuse_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("add_drc_exclusion").await;
    assert_refused_while_kicad_holds_the_project("remove_drc_exclusion").await;
}

#[tokio::test]
async fn set_solder_mask_settings_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("set_solder_mask_settings").await;
}

#[tokio::test]
async fn set_tuning_profile_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("set_tuning_profile").await;
}

#[tokio::test]
async fn delete_tuning_profile_refuses_while_kicad_holds_the_project() {
    assert_refused_while_kicad_holds_the_project("delete_tuning_profile").await;
}

/// The control: the same project with no lock and no KiCad is written by
/// every one of them.
#[tokio::test]
async fn each_writer_writes_when_no_kicad_program_holds_the_project() {
    for tool in PROJECT_FILE_WRITERS {
        let project = project_for(tool);
        let before = std::fs::read(&project.project_file).unwrap();
        let handler = handler_talking_to("").await;

        let arguments = planned(&handler, tool, &project.board).await;
        let result = call(&handler, tool, &project.board, &arguments).await;

        assert!(!result.is_error, "{tool}: {}", text_of(&result));
        assert_ne!(
            std::fs::read(&project.project_file).unwrap(),
            before,
            "{tool} did not write"
        );
    }
}

/// The project file as another writer leaves it: KiCad, another server or a
/// concurrent call that changed a key none of the writers touches.
fn rewritten_elsewhere(project_file: &Path) -> String {
    let mut project: Value =
        serde_json::from_str(&std::fs::read_to_string(project_file).unwrap()).unwrap();
    project["meta"]["rewritten_elsewhere"] = json!(true);
    format!("{}\n", serde_json::to_string_pretty(&project).unwrap())
}

/// Another writer replaces the project file between a tool's read and its
/// write (#153). The tool refuses as `conflict` and leaves the file exactly as
/// that writer left it, instead of putting its own older read back.
#[tokio::test]
async fn each_writer_refuses_a_project_file_changed_after_its_read() {
    for tool in PROJECT_FILE_WRITERS {
        let project = project_for(tool);
        let newer = rewritten_elsewhere(&project.project_file);
        crate::tools::write_hook::set(newer.clone());
        let handler = handler_talking_to("").await;

        let arguments = planned(&handler, tool, &project.board).await;
        let result = call(&handler, tool, &project.board, &arguments).await;

        assert!(
            !crate::tools::write_hook::armed(),
            "{tool} never reached the project write"
        );
        assert!(result.is_error, "{tool}: {}", text_of(&result));
        let body = body_of(&result);
        assert_eq!(body["error"]["kind"], "conflict", "{tool}: {body}");
        assert_eq!(
            body["error"]["paths"],
            json!([project.project_file.display().to_string()]),
            "{tool}: {body}"
        );
        assert_eq!(
            std::fs::read_to_string(&project.project_file).unwrap(),
            newer,
            "{tool} replaced the other writer's project file"
        );
    }
}

/// A KiCad program that opens the project after a writer's first lock check
/// leaves the project file's bytes as they were, so the revision check alone
/// would let the write through, for KiCad to revert on its next save (#804).
/// The write itself asks for the lock again, and writes nothing.
#[test]
fn the_project_write_refuses_a_lock_taken_after_the_first_check() {
    let project = project();
    let read = std::fs::read_to_string(&project.project_file).unwrap();
    let lock = lock_project(&project);

    let refusal = crate::tools::pcb_board::write_project_if_unchanged(
        &project.project_file,
        "set_design_rules",
        &read,
        &json!({ "meta": { "filename": "placement_fixture.kicad_pro" } }),
    )
    .unwrap()
    .expect("a refusal");

    let body = body_of(&refusal);
    assert_eq!(body["error"]["kind"], "unsafe_file_fallback", "{body}");
    assert_eq!(
        body["error"]["reason"], "kicad_project_lock_present",
        "{body}"
    );
    assert!(lock.exists());
    assert_eq!(
        std::fs::read_to_string(&project.project_file).unwrap(),
        read
    );
}
