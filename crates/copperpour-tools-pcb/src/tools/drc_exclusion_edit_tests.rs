//! `add_drc_exclusion` and `remove_drc_exclusion` on the project KiCad
//! 11.0.0-rc1 saved with four exclusions: `drc_exclusions_kicad11.README.md`.
//!
//! KiCad is a fake kicad-cli. Its DRC writes the report KiCad wrote for that
//! project, without the fourth finding while the project does not exclude it.
//! Its `api-server` is a mock that finds this finding, and stores the
//! exclusions it is given in the project it was started on.

use super::drc_exclusion_edit::observe_edited;
use super::drc_exclusions::{KICAD_11_CHECKS, read_project};
use crate::mcp::handler::McpHandler;
use crate::router::ToolRouter;
use crate::tools::cli::api_server::with_headless_board;
use crate::tools::{ServerConfig, ToolContext};
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi::{
    self,
    board::types::BoardLayer,
    board::{DrcErrorType, DrcExclusion, DrcMarker},
    common::project::NetClass,
    common::types::{Kiid, MarkerType, RuleSeverity, Vector2},
};
use copperpour_tool_api::test_support::{
    MockIpcServer, RecordingCaptureSink, board_mock::board_document, fixture_path, result_json,
    served_call,
};
use prost::Message;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const COMMENT: &str = "reviewed and accepted";
const TRACK: &str = "0e2937a2-3a1d-4500-820f-66413c730b12";
const PAD: &str = "b3a96f29-7750-4145-a994-dc4d3e682de0";
const BOTH: [&str; 2] = ["add_drc_exclusion", "remove_drc_exclusion"];
/// As `create_project` writes it, with no exclusions and no text variables.
const NEW_PROJECT: &str = r#"{"meta": {"version": 1}, "board": {"design_settings": {}}}"#;

fn fixture_text(name: &str) -> String {
    std::fs::read_to_string(fixture_path(name)).unwrap()
}

fn saved_by_kicad_11() -> String {
    fixture_text("drc_exclusions_kicad11.kicad_pro")
}

/// The fixture project with only the exclusions `keep` picks by index.
fn with_exclusions(keep: impl Fn(usize) -> bool) -> String {
    let mut project: Value = serde_json::from_str(&saved_by_kicad_11()).unwrap();
    let mut index = 0..;
    project["board"]["design_settings"]["drc_exclusions"]
        .as_array_mut()
        .unwrap()
        .retain(|_| keep(index.next().unwrap()));
    serde_json::to_string_pretty(&project).unwrap() + "\n"
}

fn without_the_fourth() -> String {
    with_exclusions(|index| index != 3)
}

fn the_fourth() -> Value {
    let project: Value = serde_json::from_str(&saved_by_kicad_11()).unwrap();
    project["board"]["design_settings"]["drc_exclusions"][3]["marker"].clone()
}

fn report() -> Value {
    serde_json::from_str(&fixture_text("drc_exclusions_kicad11.drc.json")).unwrap()
}

/// The fourth finding as KiCad's API returns it.
fn finding() -> DrcMarker {
    DrcMarker {
        error_type: DrcErrorType::DrcetSoldermaskBridge as i32,
        position: Some(Vector2 {
            x_nm: 115_810_000,
            y_nm: 157_800_000,
        }),
        items: vec![kiid(TRACK), kiid(PAD)],
        marker_type: MarkerType::MtDrc as i32,
        description: report()["violations"][0]["description"]
            .as_str()
            .unwrap()
            .to_owned(),
        ..Default::default()
    }
}

/// The same check on the same items, 1 mm to the right.
fn finding_beside() -> DrcMarker {
    DrcMarker {
        position: Some(Vector2 {
            x_nm: 116_810_000,
            y_nm: 157_800_000,
        }),
        ..finding()
    }
}

fn kiid(value: &str) -> Kiid {
    Kiid {
        value: value.to_owned(),
    }
}

/// `exclusion` as the fixture stores one: ProtoJSON without the default values.
fn stored(exclusion: &DrcExclusion) -> Value {
    let marker = exclusion.marker.as_ref().unwrap();
    let position = marker.position.unwrap();
    json!({
        "comment": exclusion.comment,
        "marker": {
            "error_type": marker.error_type().as_str_name(),
            "items": marker.items.iter().map(|item| json!({"value": item.value})).collect::<Vec<_>>(),
            "marker_type": marker.marker_type().as_str_name(),
            "position": {
                "x_nm": position.x_nm.to_string(),
                "y_nm": position.y_nm.to_string(),
            },
        },
    })
}

/// What a test changes in the fake KiCad.
struct Fake {
    /// What `version` runs.
    at_version: &'static str,
    /// What its DRC over the API finds, or how that ends without a result.
    drc: Result<Vec<DrcMarker>, &'static str>,
    /// A request it does not carry out, with the status and text it answers.
    refuses: Option<(&'static str, i32, &'static str)>,
    /// Whether a save writes the project too.
    saves_project: bool,
    /// The kicad-cli report once the project excludes the fourth finding.
    report: Value,
    /// Shell lines that `api-server` and `pcb drc` run first. `$board` is the
    /// path of the user's board without its extension.
    at_server: &'static str,
    at_drc: &'static str,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            at_version: "echo 11.0.0",
            drc: Ok(vec![finding()]),
            refuses: None,
            saves_project: true,
            report: report(),
            at_server: "",
            at_drc: "",
        }
    }
}

/// A board beside `project`, and Copperpour with a fake KiCad.
struct Setup {
    here: tempfile::TempDir,
    board: PathBuf,
    project: String,
    config: ServerConfig,
    handler: McpHandler,
    asked: Arc<Mutex<Vec<prost_types::Any>>>,
    _kicad: MockIpcServer,
}

impl Setup {
    async fn new(project: String, fake: Fake) -> Self {
        let here = tempfile::tempdir().unwrap();
        let path = here.path().display();
        let board = here.path().join("project/board.kicad_pcb");
        std::fs::create_dir(board.parent().unwrap()).unwrap();
        let saved_by_kicad_11 = fixture_path("rule_area_settings_kicad11/before.kicad_pcb");
        std::fs::copy(saved_by_kicad_11, &board).unwrap();
        std::fs::write(board.with_extension("kicad_pro"), &project).unwrap();

        let mut not_excluded = report();
        not_excluded["violations"].as_array_mut().unwrap().remove(0);
        std::fs::write(here.path().join("excluded.json"), fake.report.to_string()).unwrap();
        std::fs::write(here.path().join("others.json"), not_excluded.to_string()).unwrap();
        let script = format!(
            r#"#!/bin/sh
here='{path}'
board="$here/project/board"
case "$1" in
version) {} ;;
api-server)
  {}
  echo "$4" > "$here/opened"
  ln -s "$here/kicad.sock" "$3"
  exec sleep 60 ;;
pcb)
  {}
  if grep -q '{COMMENT}' "$board.kicad_pro"; then report=excluded; else report=others; fi
  cp "$here/$report.json" "$4" ;;
esac
"#,
            fake.at_version, fake.at_server, fake.at_drc
        );
        let kicad_cli =
            crate::tools::cli::test_support::write_script(here.path(), "kicad-cli", &script, "");

        let asked = Arc::new(Mutex::new(Vec::new()));
        let _kicad = mock_kicad(
            here.path(),
            fake.drc,
            fake.refuses,
            fake.saves_project,
            Arc::clone(&asked),
        );
        let config = ServerConfig {
            eager_toolsets: true,
            kicad_cli: kicad_cli.display().to_string(),
            ipc_address: String::new(),
            ..Default::default()
        };
        Self {
            here,
            board,
            project,
            handler: crate::test_handler(config.clone()).await.unwrap(),
            config,
            asked,
            _kicad,
        }
    }

    async fn call(&self, tool: &str, arguments: Value) -> Value {
        let result = served_call(&self.handler, tool, arguments).await;
        let mut body = result_json(&result);
        body["is_error"] = json!(result.is_error);
        body
    }

    /// `add_drc_exclusion` for the fourth finding, with `changes` to that.
    async fn add(&self, changes: Value) -> Value {
        let mut arguments = json!({
            "board": self.board,
            "rule": "solder_mask_bridge",
            "description": finding().description,
            "item_uuids": [TRACK, PAD],
            "comment": COMMENT,
        });
        for (name, value) in changes.as_object().unwrap() {
            arguments[name] = value.clone();
        }
        self.call("add_drc_exclusion", arguments).await
    }

    async fn remove(&self, exclusion: Value) -> Value {
        let arguments = json!({ "board": self.board, "exclusion": exclusion });
        self.call("remove_drc_exclusion", arguments).await
    }

    /// Either edit of the fourth finding's exclusion.
    async fn edit(&self, tool: &str) -> Value {
        match tool {
            "add_drc_exclusion" => self.add(json!({})).await,
            _ => self.remove(the_fourth()).await,
        }
    }

    fn project_now(&self) -> String {
        std::fs::read_to_string(self.board.with_extension("kicad_pro")).unwrap()
    }

    fn asked(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        asked.iter().map(command).collect()
    }

    /// The first request of this kind the server got.
    fn request<M: Message + Default>(&self, name: &str) -> M {
        let asked = self.asked.lock().unwrap();
        let request = asked.iter().find(|request| command(request) == name);
        M::decode(request.unwrap().value.as_slice()).unwrap()
    }

    /// `body` is a refusal of this kind that says `why`, and the project file
    /// is as it was.
    #[track_caller]
    fn assert_refused(&self, body: &Value, kind: &str, why: &str) {
        assert_eq!(body["is_error"], true, "{body:#}");
        assert_eq!(body["error"]["kind"], kind, "{body:#}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(why), "{message}");
        assert_eq!(self.project_now(), self.project);
    }
}

/// A project that does not exclude the fourth finding, or does, for `tool` to
/// change.
fn project_to_edit(tool: &str) -> String {
    match tool {
        "add_drc_exclusion" => without_the_fourth(),
        _ => saved_by_kicad_11(),
    }
}

fn command(request: &prost_types::Any) -> String {
    request.type_url.rsplit('.').next().unwrap().to_owned()
}

/// The KiCad behind the fake `api-server`, on the board named in `opened`.
fn mock_kicad(
    here: &Path,
    drc: Result<Vec<DrcMarker>, &'static str>,
    refuses: Option<(&'static str, i32, &'static str)>,
    saves_project: bool,
    asked: Arc<Mutex<Vec<prost_types::Any>>>,
) -> MockIpcServer {
    use kiapi::common::{commands, tasks, types};
    let opened = here.join("opened");
    let exclusions = Mutex::new(Vec::new());
    let address = format!("ipc://{}", here.join("kicad.sock").display());
    MockIpcServer::spawn_at(address, move |request| {
        let request = request.message.unwrap();
        let board = std::fs::read_to_string(&opened).unwrap();
        let board = Path::new(board.trim());
        let message = match command(&request).as_str() {
            "GetOpenDocuments" => Some(pack_any(
                &commands::GetOpenDocumentsResponse {
                    documents: vec![board_document(board.to_str().unwrap())],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )),
            "LoadAllLibraries" => Some(pack_any(
                &types::LibraryCommandStatus {
                    code: types::library_command_status::Code::LcsOk as i32,
                    ..Default::default()
                },
                "kiapi.common.types.LibraryCommandStatus",
            )),
            "GetLibraryStatuses" => Some(pack_any(
                &commands::LibraryStatusResponse::default(),
                "kiapi.common.commands.LibraryStatusResponse",
            )),
            "StartDrcTask" => Some(pack_any(
                &tasks::StartTaskResponse::default(),
                "kiapi.common.tasks.StartTaskResponse",
            )),
            "GetTaskStatus" => Some(pack_any(
                &tasks::TaskStatusResponse {
                    state: match drc {
                        Ok(_) => tasks::TaskState::TsCompleted,
                        Err(_) => tasks::TaskState::TsFailed,
                    } as i32,
                    error_message: drc.as_ref().err().map_or("", |failure| failure).to_owned(),
                },
                "kiapi.common.tasks.TaskStatusResponse",
            )),
            "GetDrcTaskResult" => Some(pack_any(
                &kiapi::board::tasks::DrcTaskResult {
                    violations: drc.clone().unwrap(),
                    ..Default::default()
                },
                "kiapi.board.tasks.DrcTaskResult",
            )),
            "SetBoardDesignRules" => {
                let command =
                    kiapi::board::commands::SetBoardDesignRules::decode(request.value.as_slice());
                *exclusions.lock().unwrap() = command.unwrap().rules.unwrap().exclusions;
                None
            }
            "SaveDocument" => {
                let path = board.with_extension("kicad_pro");
                let mut project: Value =
                    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                if saves_project {
                    project["board"]["design_settings"]["drc_exclusions"] =
                        exclusions.lock().unwrap().iter().map(stored).collect();
                    std::fs::write(&path, project.to_string()).unwrap();
                }
                None
            }
            other => panic!("{other} is not part of an edit"),
        };
        let (status, reason) = match refuses {
            Some((name, status, reason)) if name == command(&request) => (status, reason),
            _ => (kiapi::common::ApiStatusCode::AsOk as i32, ""),
        };
        asked.lock().unwrap().push(request);
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status,
                error_message: reason.to_owned(),
            }),
            header: None,
            message: message.or_else(|| Some(pack_any(&(), "google.protobuf.Empty"))),
        }
    })
}

/// The project ends up as KiCad saved it with this exclusion, byte for byte.
#[tokio::test]
async fn a_finding_is_excluded_by_the_entry_kicad_stores_for_it() {
    let setup = Setup::new(without_the_fourth(), Fake::default()).await;
    let body = setup.add(json!({})).await;
    assert_eq!(body["is_error"], false, "{body:#}");
    assert_eq!(setup.project_now(), saved_by_kicad_11());
    assert_eq!(body["exclusion"], the_fourth());
    assert_eq!(body["comment"], COMMENT);
    assert_eq!(body["excluded_finding"]["rule"], "solder_mask_bridge");
    assert_eq!(body["excluded_finding"]["comment"], COMMENT);
    assert_eq!(body["sources"]["exclusions"], "project_file");

    assert_eq!(
        setup.asked(),
        [
            "GetOpenDocuments",
            "StartDrcTask",
            "GetTaskStatus",
            "GetDrcTaskResult",
            "SetBoardDesignRules",
            "GetOpenDocuments",
            "SaveDocument",
        ]
    );
    let start: kiapi::board::tasks::StartDrcTask = setup.request("StartDrcTask");
    assert!(!start.test_schematic_parity);
}

/// It has all that its findings depend on, and leaves nothing beside the
/// user's files.
#[tokio::test]
async fn kicad_works_on_a_copy_of_the_board_the_project_and_the_rules() {
    let fake = Fake {
        at_server: r#"cp -R "$(dirname "$4")" "$here/copy""#,
        ..Default::default()
    };
    let setup = Setup::new(without_the_fourth(), fake).await;
    std::fs::write(setup.board.with_extension("kicad_dru"), "(version 1)\n").unwrap();
    let body = setup.add(json!({})).await;
    assert_eq!(body["is_error"], false, "{body:#}");

    let project = setup.board.parent().unwrap();
    let opened = std::fs::read_to_string(setup.here.path().join("opened")).unwrap();
    assert!(!Path::new(opened.trim()).starts_with(project), "{opened}");
    let copy = setup.here.path().join("copy");
    for directory in [project, &copy] {
        let mut files: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|file| file.unwrap().file_name())
            .collect();
        files.sort();
        assert_eq!(
            files,
            ["board.kicad_dru", "board.kicad_pcb", "board.kicad_pro"]
        );
    }
    for file in ["board.kicad_dru", "board.kicad_pcb"] {
        let [copied, own] = [&copy, project].map(|at| std::fs::read(at.join(file)).unwrap());
        assert_eq!(copied, own, "{file}");
    }
    let copied = std::fs::read_to_string(copy.join("board.kicad_pro")).unwrap();
    assert_eq!(copied, setup.project);
}

/// `list_drc_exclusions` gives the exclusion that goes back in.
#[tokio::test]
async fn an_exclusion_is_removed_and_the_others_stay() {
    let setup = Setup::new(saved_by_kicad_11(), Fake::default()).await;
    let listed = setup
        .call("list_drc_exclusions", json!({ "board": setup.board }))
        .await;
    let body = setup
        .remove(listed["exclusions"][3]["exclusion"].clone())
        .await;
    assert_eq!(body["is_error"], false, "{body:#}");
    assert_eq!(setup.project_now(), without_the_fourth());
    assert_eq!(body["exclusion"], the_fourth());
    assert_eq!(body["comment"], COMMENT);
    assert_eq!(body["still_excluded_findings"], json!([]));
    assert!(setup.asked().is_empty(), "a removal needs no session");
}

/// The rule, the text and both items have to be the finding's.
#[tokio::test]
async fn a_finding_that_kicad_does_not_report_is_stale() {
    let setup = Setup::new(without_the_fourth(), Fake::default()).await;
    for change in [
        json!({ "rule": "clearance" }),
        json!({ "description": "Front solder mask aperture bridges items" }),
        json!({ "item_uuids": [TRACK] }),
        json!({ "item_uuids": [PAD, TRACK] }),
    ] {
        let body = setup.add(change).await;
        setup.assert_refused(&body, "stale_target", "reports no such finding");
    }
}

#[tokio::test]
async fn findings_alike_are_refused_until_one_is_named() {
    let on_a_layer = DrcMarker {
        layer: BoardLayer::BlFCu as i32,
        ..finding()
    };
    let mut three_items = finding();
    three_items.items.push(kiid(TRACK));
    let fake = Fake {
        drc: Ok(vec![finding(), finding_beside(), on_a_layer, three_items]),
        ..Default::default()
    };
    let setup = Setup::new(without_the_fourth(), fake).await;
    let candidates = json!([
        "115.81 mm, 157.8 mm",
        "116.81 mm, 157.8 mm",
        "115.81 mm, 157.8 mm, F.Cu",
        format!("115.81 mm, 157.8 mm, {TRACK}"),
    ]);
    for named in [json!({}), json!({ "candidate": "116.81 mm" })] {
        let body = setup.add(named).await;
        setup.assert_refused(&body, "ambiguous_target", "has to name the finding");
        assert_eq!(body["error"]["candidates"], candidates);
    }

    let body = setup.add(json!({ "candidate": candidates[1] })).await;
    assert_eq!(body["is_error"], false, "{body:#}");
    assert_eq!(body["exclusion"]["position"]["x_nm"], "116810000");
}

/// The finding alike is excluded already, so the DRC after the edit has two.
#[tokio::test]
async fn a_finding_is_excluded_beside_one_alike() {
    let mut report = report();
    let alike = report["violations"][0].clone();
    report["violations"].as_array_mut().unwrap().push(alike);
    report["violations"][0]["comment"] = json!("another reason");
    let fake = Fake {
        drc: Ok(vec![
            DrcMarker {
                excluded: true,
                ..finding()
            },
            finding_beside(),
        ]),
        report,
        ..Default::default()
    };
    let setup = Setup::new(without_the_fourth(), fake).await;
    let the_excluded = json!({ "candidate": "115.81 mm, 157.8 mm" });
    let body = setup.add(the_excluded).await;
    setup.assert_refused(&body, "plan_blocked", "already excluded");
    let body = setup.add(json!({})).await;
    assert_eq!(body["is_error"], false, "{body:#}");
    assert_eq!(body["exclusion"]["position"]["x_nm"], "116810000");
    assert_eq!(body["excluded_finding"]["comment"], COMMENT);
}

#[tokio::test]
async fn a_finding_that_kicad_would_not_exclude_alone_is_refused() {
    let excluded = DrcMarker {
        excluded: true,
        ..finding()
    };
    let same_to_kicad = DrcMarker {
        violating_rule: "mask".into(),
        description: "Rear solder mask aperture bridges items with different nets".into(),
        severity: RuleSeverity::RsWarning as i32,
        excluded: true,
        ..finding()
    };
    let unconnected_on = |layer: BoardLayer| DrcMarker {
        error_type: DrcErrorType::DrcetUnconnectedItems as i32,
        layer: layer as i32,
        ..finding()
    };
    let on_two_layers = [BoardLayer::BlFCu, BoardLayer::BlBCu].map(unconnected_on);
    let mut five_items = finding();
    five_items.items.extend(vec![kiid(TRACK); 3]);
    for (rule, drc, why) in [
        ("solder_mask_bridge", vec![excluded], "already excluded"),
        (
            "solder_mask_bridge",
            vec![finding(), same_to_kicad],
            "cannot tell 2 findings",
        ),
        (
            "unconnected_items",
            on_two_layers.to_vec(),
            "cannot tell 2 findings",
        ),
        ("solder_mask_bridge", vec![five_items], "has 5 items"),
    ] {
        let fake = Fake {
            drc: Ok(drc),
            ..Default::default()
        };
        let setup = Setup::new(without_the_fourth(), fake).await;
        let body = setup.add(json!({ "rule": rule })).await;
        setup.assert_refused(&body, "plan_blocked", why);
    }
}

#[tokio::test]
async fn an_exclusion_without_a_reason_a_known_check_or_items_is_refused() {
    let setup = Setup::new(without_the_fourth(), Fake::default()).await;
    for (field, value) in [
        ("comment", json!(" \n")),
        ("rule", json!("via_stitch_overlap")),
        ("item_uuids", json!([])),
    ] {
        let body = setup.add(json!({ field: value })).await;
        setup.assert_refused(&body, "invalid_argument", field);
        assert_eq!(body["error"]["field"], field);
    }
    assert!(setup.asked().is_empty());
}

#[tokio::test]
async fn an_exclusion_the_project_does_not_store_is_stale() {
    let setup = Setup::new(without_the_fourth(), Fake::default()).await;
    let body = setup.remove(the_fourth()).await;
    setup.assert_refused(&body, "stale_target", "stores no such exclusion");
}

#[tokio::test]
async fn a_kicad_cli_before_11_is_refused() {
    for tool in BOTH {
        let fake = Fake {
            at_version: "echo 10.0.9",
            ..Default::default()
        };
        let setup = Setup::new(project_to_edit(tool), fake).await;
        let body = setup.edit(tool).await;
        setup.assert_refused(&body, "unsupported_capability", "needs KiCad 11");
        assert_eq!(body["error"]["kicad_version"], "10.0.9");
    }
}

#[tokio::test]
async fn a_missing_kicad_cli_is_refused() {
    for tool in BOTH {
        let setup = Setup::new(project_to_edit(tool), Fake::default()).await;
        std::fs::remove_file(&setup.config.kicad_cli).unwrap();
        let body = setup.edit(tool).await;
        setup.assert_refused(&body, "plan_blocked", "Install KiCad 11");
        assert_eq!(body["error"]["operation"], tool);
    }
}

#[tokio::test]
async fn a_kicad_cli_that_fails_changes_nothing() {
    for tool in BOTH {
        let fake = Fake {
            at_version: "echo broken >&2; exit 3",
            ..Default::default()
        };
        let setup = Setup::new(project_to_edit(tool), fake).await;
        let body = setup.edit(tool).await;
        setup.assert_refused(&body, "handler_error", "broken");
    }
}

/// KiCad 10 opens this board, and drops the entry when it saves.
#[tokio::test]
async fn a_board_that_kicad_11_has_not_saved_is_refused() {
    for tool in BOTH {
        let setup = Setup::new(project_to_edit(tool), Fake::default()).await;
        let saved_by_kicad_10 = fixture_path("specctra_two_resistors.kicad_pcb");
        std::fs::copy(saved_by_kicad_10, &setup.board).unwrap();
        let body = setup.edit(tool).await;
        setup.assert_refused(&body, "plan_blocked", "Open the board in KiCad 11");
    }
}

fn exclusions_of(project: &str) -> Vec<Value> {
    let project: Value = serde_json::from_str(project).unwrap();
    let stored = &project["board"]["design_settings"]["drc_exclusions"];
    stored.as_array().cloned().unwrap_or_default()
}

/// KiCad 11 leaves a project as KiCad 10 or `create_project` wrote it until a
/// setting changes.
#[tokio::test]
async fn an_exclusion_is_added_to_a_project_that_kicad_11_has_not_rewritten() {
    let saved_by_kicad_10 = fixture_text("drc_exclusions_issue17429.kicad_pro");
    for project in [saved_by_kicad_10.as_str(), NEW_PROJECT] {
        let mut expected = exclusions_of(project);
        expected.extend(exclusions_of(&saved_by_kicad_11()).pop());
        let setup = Setup::new(project.to_owned(), Fake::default()).await;
        let body = setup.add(json!({})).await;
        assert_eq!(body["is_error"], false, "{body:#}");
        assert_eq!(exclusions_of(&setup.project_now()), expected);
    }
}

/// The findings that KiCad 11 still excludes by other `unconnected_items` keys
/// are on other items.
#[tokio::test]
async fn an_exclusion_that_kicad_10_saved_is_removed() {
    let project = fixture_text("drc_exclusions_issue17429.kicad_pro");
    let mut expected = exclusions_of(&project);
    let removed = expected.pop().unwrap();
    let setup = Setup::new(project, Fake::default()).await;
    let body = setup.remove(removed[0].clone()).await;
    assert_eq!(body["is_error"], false, "{body:#}");
    assert_eq!(exclusions_of(&setup.project_now()), expected);
    assert_eq!(body["still_excluded_findings"], json!([]));
}

#[tokio::test]
async fn a_board_or_project_that_does_not_exist_is_refused() {
    for (extension, why) in [
        ("kicad_pcb", "Board not found"),
        ("kicad_pro", "No project file"),
    ] {
        for tool in BOTH {
            let setup = Setup::new(project_to_edit(tool), Fake::default()).await;
            std::fs::remove_file(setup.board.with_extension(extension)).unwrap();
            let project = || std::fs::read_to_string(setup.board.with_extension("kicad_pro")).ok();
            let before = project();
            let body = setup.edit(tool).await;
            assert_eq!(body["error"]["kind"], "file_not_found", "{body:#}");
            let message = body["message"].as_str().unwrap();
            assert!(message.contains(why), "{message}");
            assert_eq!(project(), before);
        }
    }
}

/// KiCad ends with 1 when it cannot open the board, and otherwise crashed,
/// which is reported.
#[tokio::test]
async fn a_kicad_that_ends_early_changes_nothing() {
    for (at_server, kind, why) in [
        (
            "echo 'Failed to load board' >&2; exit 1",
            "malformed_file",
            "Failed to load board",
        ),
        (
            "echo 'out of memory' >&2; exit 134",
            "handler_error",
            "out of memory. The project is unchanged.",
        ),
    ] {
        let fake = Fake {
            at_server,
            ..Default::default()
        };
        let setup = Setup::new(without_the_fourth(), fake).await;
        let reporter = RecordingCaptureSink::install(&setup.handler);
        let body = setup.add(json!({})).await;
        setup.assert_refused(&body, kind, why);
        let reported = usize::from(kind == "handler_error");
        assert_eq!(reporter.captured().len(), reported, "{kind}");
    }
}

#[tokio::test]
async fn a_drc_that_kicad_does_not_finish_is_refused_with_its_reason() {
    let fake = Fake {
        drc: Err("could not compile custom design rules"),
        ..Default::default()
    };
    let setup = Setup::new(without_the_fourth(), fake).await;
    let body = setup.add(json!({})).await;
    setup.assert_refused(
        &body,
        "plan_blocked",
        "could not compile custom design rules",
    );
}

/// A full disk is KiCad 11's `AS_INTERNAL_ERROR`, 9, which is not an explicit
/// refusal that proves nothing changed.
#[tokio::test]
async fn a_request_that_kicad_does_not_carry_out_changes_nothing() {
    for (refuses, kind, why) in [
        (
            (
                "SetBoardDesignRules",
                kiapi::common::ApiStatusCode::AsBadRequest as i32,
                "Invalid board design rules: diff_pair_dimensions_list[1].gap",
            ),
            "plan_blocked",
            "KiCad refused SetBoardDesignRules: Invalid board design rules: \
             diff_pair_dimensions_list[1].gap. Nothing was changed.",
        ),
        (
            ("SaveDocument", 9, "board could not be saved"),
            "handler_error",
            "KiCad IPC error: board could not be saved (AS_INTERNAL_ERROR). The project is \
             unchanged.",
        ),
    ] {
        let fake = Fake {
            refuses: Some(refuses),
            ..Default::default()
        };
        let setup = Setup::new(without_the_fourth(), fake).await;
        let body = setup.add(json!({})).await;
        setup.assert_refused(&body, kind, "");
        assert_eq!(body["message"], why);
    }
}

#[test]
fn as_internal_error_maps_to_typed_rejection_with_unknown_outcome() {
    let error = anyhow::Error::new(copperpour_ipc::client::ApiStatusError {
        code: kiapi::common::ApiStatusCode::AsInternalError as i32,
        code_name: "AS_INTERNAL_ERROR".to_string(),
        message: "board could not be saved".to_string(),
        command: "SaveDocument".to_string(),
        accepted_change: None,
    });
    assert!(!copperpour_ipc::client::is_explicit_refusal(
        "AS_INTERNAL_ERROR"
    ));
    let failure = copperpour_ipc::IpcFailure::from_error(error);
    match &failure {
        copperpour_ipc::IpcFailure::Rejected { status, message } => {
            assert_eq!(status.as_deref(), Some("AS_INTERNAL_ERROR"));
            assert!(message.contains("board could not be saved"), "{message}");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
    let guidance = copperpour_tool_api::tools::ipc_recovery::for_ipc_failure(&failure);
    assert_eq!(guidance.cause, "kicad_api_rejection");
    assert_eq!(guidance.mutation_outcome, "unknown");
    assert!(!guidance.retry_safe);
}

/// The API's name of each check, from which a finding's `rule` is read.
#[test]
fn kicads_api_knows_every_check() {
    for (name, check) in KICAD_11_CHECKS {
        assert!(DrcErrorType::from_str_name(name).is_some(), "{check}");
    }
}

/// KiCad can report a save that left the project out. The copy then still has
/// what it was made with, here one exclusion.
#[tokio::test]
async fn a_save_without_the_project_adds_nothing() {
    let fake = Fake {
        drc: Ok(vec![finding_beside()]),
        saves_project: false,
        ..Default::default()
    };
    let setup = Setup::new(with_exclusions(|index| index == 3), fake).await;
    let body = setup.add(json!({})).await;
    setup.assert_refused(
        &body,
        "handler_error",
        "KiCad saved no exclusion for the finding. The project is unchanged.",
    );
}

/// The finding may be gone with the board, or from a board or by rules that
/// changed since KiCad read them, and a changed project is another writer's.
#[tokio::test]
async fn a_file_changed_while_kicad_has_the_copy_is_a_conflict() {
    for (extension, at_server) in [
        ("kicad_pcb", r#"echo >> "$board.kicad_pcb""#),
        ("kicad_pcb", r#"rm "$board.kicad_pcb""#),
        ("kicad_dru", r#"echo '(version 1)' > "$board.kicad_dru""#),
        ("kicad_pro", r#"echo >> "$board.kicad_pro""#),
    ] {
        let fake = Fake {
            at_server,
            ..Default::default()
        };
        let setup = Setup::new(without_the_fourth(), fake).await;
        let body = setup.add(json!({})).await;
        assert_eq!(body["error"]["kind"], "conflict", "{extension}: {body:#}");
        let paths = body["error"]["paths"].to_string();
        assert!(paths.contains(extension), "{paths}");
        assert_eq!(setup.project_now().trim_end(), setup.project.trim_end());
    }
}

/// `remove` starts no KiCad before its write but for the version.
#[tokio::test]
async fn a_project_changed_before_an_exclusion_is_removed_is_a_conflict() {
    let fake = Fake {
        at_version: r#"echo >> "$board.kicad_pro"; echo 11.0.0"#,
        ..Default::default()
    };
    let setup = Setup::new(saved_by_kicad_11(), fake).await;
    let body = setup.remove(the_fourth()).await;
    assert_eq!(body["error"]["kind"], "conflict", "{body:#}");
    assert_eq!(setup.project_now(), format!("{}\n", setup.project));
}

/// The project file is changed by then, so the caller is told to look.
#[tokio::test]
async fn an_edit_that_the_drc_does_not_show_is_uncertain() {
    for (tool, at_drc, why) in [
        (
            "add_drc_exclusion",
            r#"cp "$here/others.json" "$4"; exit"#,
            "newly excluded",
        ),
        (
            "remove_drc_exclusion",
            r#"cp "$here/excluded.json" "$4"; exit"#,
            "still excludes the finding",
        ),
        ("add_drc_exclusion", "echo broken >&2; exit 3", "broken"),
        ("remove_drc_exclusion", "echo broken >&2; exit 3", "broken"),
        ("add_drc_exclusion", "echo broken >&2; exit 1", "broken"),
        ("remove_drc_exclusion", "echo broken >&2; exit 1", "broken"),
    ] {
        let fake = Fake {
            at_drc,
            ..Default::default()
        };
        let setup = Setup::new(project_to_edit(tool), fake).await;
        let body = setup.edit(tool).await;
        let kind = &body["error"]["kind"];
        assert_eq!(kind, "mutation_outcome_uncertain", "{tool}: {body:#}");
        assert_eq!(body["error"]["operation"], tool);
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(why), "{message}");
        assert_ne!(setup.project_now(), setup.project, "{tool}");
    }
}

/// The one finding that this DRC excludes was excluded before the edit.
#[tokio::test]
async fn a_finding_alike_does_not_stand_in_for_the_one_excluded() {
    let alike = DrcMarker {
        excluded: true,
        ..finding()
    };
    let fake = Fake {
        drc: Ok(vec![alike, finding_beside()]),
        ..Default::default()
    };
    let setup = Setup::new(without_the_fourth(), fake).await;
    let body = setup.add(json!({})).await;
    assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
}

/// Another program put the project back between the edit and the DRC.
#[tokio::test]
async fn an_edit_that_is_not_there_for_the_drc_is_uncertain() {
    let setup = Setup::new(saved_by_kicad_11(), Fake::default()).await;
    let router = Arc::new(ToolRouter::empty());
    let ctx: ToolContext = ToolContext::new(setup.config.clone(), router);
    let mut edited = read_project(&setup.board).await.unwrap().unwrap();
    edited.json = serde_json::from_str(&without_the_fourth()).unwrap();
    let observed = observe_edited(&ctx, &setup.board, &edited, "remove_drc_exclusion").await;
    let body = result_json(&observed.err().unwrap());
    assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("changed again"), "{message}");
}

/// A custom rule of severity `exclusion` excludes the finding as well, or the
/// project excludes another one on the same items.
#[tokio::test]
async fn a_finding_that_something_else_excludes_is_listed_after_a_removal() {
    let mut another: Value = serde_json::from_str(&saved_by_kicad_11()).unwrap();
    another["board"]["design_settings"]["drc_exclusions"]
        .as_array_mut()
        .unwrap()
        .push(stored(&DrcExclusion {
            marker: Some(finding_beside()),
            comment: COMMENT.into(),
        }));
    for (project, by_rule) in [(saved_by_kicad_11(), true), (another.to_string(), false)] {
        let fake = Fake {
            at_drc: r#"cp "$here/excluded.json" "$4"; exit"#,
            ..Default::default()
        };
        let setup = Setup::new(project, fake).await;
        if by_rule {
            std::fs::copy(
                fixture_path("drc_exclusions_rule.kicad_dru"),
                setup.board.with_extension("kicad_dru"),
            )
            .unwrap();
        }
        let body = setup.remove(the_fourth()).await;
        assert_eq!(body["is_error"], false, "{body:#}");
        assert_eq!(
            body["still_excluded_findings"][0]["rule"],
            "solder_mask_bridge"
        );
    }
}

/// `kicad-cli pcb drc` loads the footprint libraries before its DRC, and the
/// copy has to find the ones of the user's project, also when that has a
/// `KIPRJMOD` of its own.
#[tokio::test]
async fn a_library_check_loads_the_projects_libraries() {
    let mut with_its_own: Value = serde_json::from_str(NEW_PROJECT).unwrap();
    with_its_own["text_variables"]["KIPRJMOD"] = json!("/libraries");
    for project in [NEW_PROJECT.to_owned(), with_its_own.to_string()] {
        let fake = Fake {
            at_server: r#"cp -R "$(dirname "$4")" "$here/copy""#,
            ..Default::default()
        };
        let setup = Setup::new(project, fake).await;
        let body = setup.add(json!({ "rule": "lib_footprint_mismatch" })).await;
        setup.assert_refused(&body, "stale_target", "reports no such finding");
        assert_eq!(
            setup.asked()[..4],
            [
                "GetOpenDocuments",
                "LoadAllLibraries",
                "GetLibraryStatuses",
                "StartDrcTask",
            ]
        );
        let copy = setup.here.path().join("copy");
        let copied = |name| std::fs::read_to_string(copy.join(name)).unwrap();
        let table = copied("fp-lib-table");
        assert!(
            table.contains(r#"(type "Table")(uri "${COPPERPOUR_PROJECT}/fp-lib-table")"#),
            "{table}"
        );
        let copied: Value = serde_json::from_str(&copied("board.kicad_pro")).unwrap();
        let own: Value = serde_json::from_str(&setup.project).unwrap();
        let directory = json!(setup.board.parent().unwrap());
        let libraries = own.pointer("/text_variables/KIPRJMOD");
        assert_eq!(
            copied["text_variables"],
            json!({
                "COPPERPOUR_PROJECT": directory,
                "KIPRJMOD": libraries.unwrap_or(&directory),
            })
        );
    }
}

#[tokio::test]
async fn a_parity_check_reads_the_projects_schematic() {
    let fake = Fake {
        at_server: r#"cp "$(dirname "$4")/board.kicad_sch" "$here/sheet""#,
        ..Default::default()
    };
    let setup = Setup::new(without_the_fourth(), fake).await;
    let body = setup.add(json!({ "rule": "net_conflict" })).await;
    setup.assert_refused(&body, "plan_blocked", "does not exist");
    assert!(setup.asked().is_empty());

    let schematic = setup.board.with_extension("kicad_sch");
    std::fs::copy(fixture_path("batch_connect_kicad10.kicad_sch"), &schematic).unwrap();
    let body = setup.add(json!({ "rule": "net_conflict" })).await;
    setup.assert_refused(&body, "stale_target", "reports no such finding");
    let start: kiapi::board::tasks::StartDrcTask = setup.request("StartDrcTask");
    assert!(start.test_schematic_parity);
    assert_eq!(
        std::fs::read(setup.here.path().join("sheet")).unwrap(),
        std::fs::read(&schematic).unwrap()
    );
}

/// Live, on KiCad's own ecc83 demo, whose board KiCad 11 saves first: one
/// finding of each check that `run_drc` reports with items is excluded, KiCad
/// keeps the entries when a new net class has it rewrite the project, and
/// removing them leaves that project and the DRC as they were. The output names
/// each check, and any finding that is refused because KiCad would not exclude
/// it alone.
///
///     KICAD_CLI=/usr/bin/kicad-cli KICAD_DEMOS=/usr/share/kicad/demos \
///     cargo test -p copperpour-tools-pcb --lib live_exclusions -- --ignored --nocapture
#[tokio::test]
#[ignore = "needs a real KiCad 11 kicad-cli and the bundled KiCad demos"]
async fn live_exclusions_are_kept_by_kicad_and_removed() {
    let variable = |name, default: &str| std::env::var(name).unwrap_or(default.to_owned());
    let kicad_cli = variable("KICAD_CLI", "kicad-cli");
    let demo = PathBuf::from(variable("KICAD_DEMOS", "/usr/share/kicad/demos")).join("ecc83");
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "ecc83-pp.kicad_pcb",
        "ecc83-pp.kicad_pro",
        "ecc83-pp.kicad_sch",
        "ecc83-pp.kicad_sym",
        "fp-lib-table",
    ] {
        std::fs::copy(demo.join(name), dir.path().join(name)).unwrap();
    }
    let board = dir.path().join("ecc83-pp.kicad_pcb");
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        kicad_cli: kicad_cli.clone(),
        ipc_address: String::new(),
        ..Default::default()
    })
    .await
    .unwrap();
    let served = async |tool: &str, mut arguments: Value| {
        arguments["board"] = json!(board);
        served_call(&handler, tool, arguments).await
    };
    let call = async |tool: &str, arguments: Value| {
        let result = served(tool, arguments).await;
        assert!(!result.is_error, "{tool}: {:#}", result_json(&result));
        result_json(&result)
    };
    let project = || -> Value {
        let text = std::fs::read_to_string(board.with_extension("kicad_pro")).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let save_in_kicad = async |change: fn(&KiCadIpcClient) -> anyhow::Result<()>| {
        with_headless_board(&kicad_cli, &board, move |kicad, _| {
            change(kicad)?;
            kicad.save_board()
        })
        .await
        .unwrap();
        // Why the tools give KiCad a copy: ending it leaves its lock behind.
        let lock = std::fs::remove_file(board.with_file_name("~ecc83-pp.kicad_pro.lck"));
        let settings = &project()["board"]["design_settings"]["meta"];
        eprintln!(
            "saved: lock left behind {}, design settings {settings}",
            lock.is_ok()
        );
    };
    let stored = async || {
        let listed = call("list_drc_exclusions", json!({})).await;
        let mut stored = listed["exclusions"].as_array().unwrap().clone();
        stored.sort_by_key(|exclusion| exclusion["exclusion"].to_string());
        stored
    };

    save_in_kicad(|_| Ok(())).await;
    // The tools have to take the older project, whether or not KiCad rewrote it.
    let older = demo.join("ecc83-pp.kicad_pro");
    std::fs::copy(older, board.with_extension("kicad_pro")).unwrap();
    let report_before = call("run_drc", json!({ "limit": 1000 })).await;
    let mut rules = std::collections::BTreeSet::new();
    for finding in report_before["violations"].as_array().unwrap() {
        let items = finding["items"].as_array().unwrap();
        let rule = finding["rule"].as_str().unwrap();
        if items.is_empty() || rules.contains(rule) {
            continue;
        }
        let mut arguments = json!({
            "rule": rule,
            "description": finding["description"],
            "item_uuids": items.iter().map(|item| &item["uuid"]).collect::<Vec<_>>(),
            "comment": format!("{rule} is accepted"),
        });
        let mut added = result_json(&served("add_drc_exclusion", arguments.clone()).await);
        if added["error"]["kind"] == "ambiguous_target" {
            arguments["candidate"] = added["error"]["candidates"][0].clone();
            added = result_json(&served("add_drc_exclusion", arguments).await);
        }
        if added["error"].is_null() {
            eprintln!("{rule}: {}", added["exclusion"]);
            rules.insert(rule);
        } else {
            eprintln!("{rule}: {}", added["message"]);
            assert_eq!(added["error"]["kind"], "plan_blocked");
        }
    }
    assert!(!rules.is_empty(), "the demo has findings to exclude");

    let added = stored().await;
    assert_eq!(added.len(), rules.len());
    for exclusion in &added {
        assert_eq!(exclusion["matches_current_finding"], true, "{exclusion:#}");
    }
    save_in_kicad(|kicad| {
        kicad.merge_net_classes(vec![NetClass {
            name: "unused".into(),
            ..Default::default()
        }])
    })
    .await;
    let mut rewritten = project();
    let classes = rewritten["net_settings"]["classes"].to_string();
    assert!(classes.contains("unused"), "KiCad did not save the project");
    assert_eq!(stored().await, added, "KiCad changed an entry");

    for exclusion in added {
        let exclusion = json!({ "exclusion": exclusion["exclusion"] });
        let removed = call("remove_drc_exclusion", exclusion).await;
        assert_eq!(removed["still_excluded_findings"], json!([]));
    }
    rewritten["board"]["design_settings"]["drc_exclusions"] = json!([]);
    assert_eq!(project(), rewritten);
    let report = call("run_drc", json!({})).await;
    assert_eq!(report["by_rule"], report_before["by_rule"]);
}
