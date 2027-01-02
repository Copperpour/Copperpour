//! `live_schematic` of `run_erc` against a mock KiCad 11 that has
//! `project_ownership/complex_hierarchy` open. It places one sheet twice.

use super::*;
use crate::tools::ServerConfig;
use crate::tools::erc_severity::ERC_CHECKS;
use crate::tools::live_schematic::failed;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi::{
    self,
    common::{
        ApiResponse, ApiResponseStatus, ApiStatusCode,
        tasks::{StartTaskResponse, TaskState, TaskStatusResponse},
        types::{DocumentType, Kiid, ProjectSpecifier, Vector2, document_specifier::Identifier},
    },
    schematic::tasks::{ErcTaskResult, StartErcTask},
};
use copperpour_tool_api::test_support::{MockIpcServer, fixture_path, result_json, served_call};
use prost::Message;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const ROOT: &str = "5b9623a5-6d01-41fc-9865-e1bc779418c8";
/// The second place of `ampli_ht.kicad_sch`.
const SECOND: &str = "00000000-0000-0000-0000-00004b3a13a4";

struct Fake {
    version: (u32, u32),
    /// The open project, or how KiCad refuses to say.
    open: Result<&'static str, ApiStatusCode>,
    violations: Vec<ErcMarker>,
    ends: (TaskState, &'static str),
    refuses: Option<ApiStatusCode>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            version: (11, 0),
            open: Ok("complex_hierarchy"),
            violations: Vec::new(),
            ends: (TaskState::TsCompleted, ""),
            refuses: None,
        }
    }
}

struct Setup {
    here: tempfile::TempDir,
    asked: Arc<Mutex<Vec<String>>>,
    kicad: MockIpcServer,
}

impl Setup {
    fn new(fake: Fake) -> Self {
        let here = tempfile::tempdir().unwrap();
        for name in [
            "complex_hierarchy.kicad_pro",
            "complex_hierarchy.kicad_sch",
            "ampli_ht.kicad_sch",
        ] {
            let source = fixture_path(format!("project_ownership/{name}"));
            std::fs::copy(source, here.path().join(name)).unwrap();
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (seen, folder) = (Arc::clone(&asked), here.path().to_path_buf());
        let kicad = MockIpcServer::spawn("live-erc", move |request| {
            let command = request.message.unwrap();
            let name = command.type_url.rsplit('.').next().unwrap();
            seen.lock().unwrap().push(name.to_owned());
            let (status, message) = match answer(&fake, &folder, name, &command.value) {
                Ok(message) => (ApiStatusCode::AsOk, Some(message)),
                Err(status) => (status, None),
            };
            ApiResponse {
                status: Some(ApiResponseStatus {
                    status: status as i32,
                    error_message: "refused".into(),
                }),
                header: None,
                message,
            }
        });
        Self { here, asked, kicad }
    }

    fn schematic(&self) -> PathBuf {
        self.here.path().join("complex_hierarchy.kicad_sch")
    }

    /// There is no kicad-cli: an answer can come from the open schematic only.
    async fn check(&self, mut arguments: Value) -> Value {
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            kicad_cli: String::new(),
            ipc_address: self.kicad.address().to_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
        arguments["schematic"] = json!(self.schematic());
        if arguments.get("live_schematic").is_none() {
            arguments["live_schematic"] = json!(true);
        }
        let result = served_call(&handler, "run_erc", arguments).await;
        let mut body = result_json(&result);
        body["is_error"] = json!(result.is_error);
        body
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn answer(
    fake: &Fake,
    folder: &Path,
    name: &str,
    request: &[u8],
) -> Result<prost_types::Any, ApiStatusCode> {
    use kiapi::common::{commands, types::KiCadVersion};
    let project = |name: &str| ProjectSpecifier {
        name: name.into(),
        // With the separator at its end, as KiCad gives it.
        path: folder.join("").display().to_string(),
    };
    Ok(match name {
        "GetVersion" => pack_any(
            &commands::GetVersionResponse {
                version: Some(KiCadVersion {
                    major: fake.version.0,
                    minor: fake.version.1,
                    patch: 0,
                    full_version: format!("{}.{}.0", fake.version.0, fake.version.1),
                }),
            },
            "kiapi.common.commands.GetVersionResponse",
        ),
        "GetOpenDocuments" => pack_any(
            &commands::GetOpenDocumentsResponse {
                documents: vec![DocumentSpecifier {
                    r#type: DocumentType::DoctypeSchematic as i32,
                    project: Some(project(fake.open?)),
                    // The sheet the editor shows is not the root.
                    identifier: Some(Identifier::SheetPath(sheet(&[ROOT, SECOND]))),
                }],
            },
            "kiapi.common.commands.GetOpenDocumentsResponse",
        ),
        "StartErcTask" => {
            let document = StartErcTask::decode(request).unwrap().document.unwrap();
            assert_eq!(document.project, Some(project("complex_hierarchy")));
            assert_eq!(document.identifier, None);
            if let Some(status) = fake.refuses {
                return Err(status);
            }
            pack_any(
                &StartTaskResponse::default(),
                "kiapi.common.tasks.StartTaskResponse",
            )
        }
        "GetTaskStatus" => pack_any(
            &TaskStatusResponse {
                state: fake.ends.0 as i32,
                error_message: fake.ends.1.into(),
            },
            "kiapi.common.tasks.TaskStatusResponse",
        ),
        "GetErcTaskResult" => pack_any(
            &ErcTaskResult {
                violations: fake.violations.clone(),
                ..Default::default()
            },
            "kiapi.schematic.tasks.ErcTaskResult",
        ),
        "SaveDocumentToString" => {
            let command = commands::SaveDocumentToString::decode(request).unwrap();
            let file = match command.document.unwrap().identifier {
                Some(Identifier::SheetPath(path)) if path.path.len() > 1 => "ampli_ht",
                _ => "complex_hierarchy",
            };
            let saved = std::fs::read_to_string(folder.join(format!("{file}.kicad_sch"))).unwrap();
            pack_any(
                &commands::SavedDocumentResponse {
                    document: None,
                    // An unsaved rename.
                    contents: saved.replace("\"S_OUT+\"", "\"RENAMED\""),
                },
                "kiapi.common.commands.SavedDocumentResponse",
            )
        }
        other => panic!("unexpected {other}"),
    })
}

fn sheet(ids: &[&str]) -> SheetPath {
    SheetPath {
        path: ids
            .iter()
            .map(|id| Kiid {
                value: (*id).into(),
            })
            .collect(),
        path_human_readable: if ids.len() == 1 {
            "/"
        } else {
            "/ampli_ht_horizontal/"
        }
        .into(),
    }
}

fn marker(check: ErcErrorType, severity: RuleSeverity, on: &[&str], items: &[&str]) -> ErcMarker {
    ErcMarker {
        error_type: check as i32,
        severity: severity as i32,
        description: "KiCad's words".into(),
        position: Some(Vector2 {
            x_nm: 54_610_000,
            y_nm: 63_500_000,
        }),
        items: items
            .iter()
            .map(|id| Kiid {
                value: (*id).into(),
            })
            .collect(),
        main_item_sheet_path: Some(sheet(on)),
        ..Default::default()
    }
}

#[tokio::test]
async fn findings_of_the_open_schematic_name_their_items_and_source() {
    use {ErcErrorType::*, RuleSeverity::*};
    let mut two_sheets = marker(
        ErcetPinToPinError,
        RsError,
        &[ROOT, SECOND],
        // RV201 on the first place of its sheet and RV301 on the second.
        &[
            "0096e1bb-61bf-49dc-a2ee-7b2453e86da5",
            "93beff75-77b5-4919-87c2-bc5dcd4e4f80",
        ],
    );
    two_sheets.aux_item_sheet_path = Some(sheet(&[ROOT]));
    let mut label = marker(
        ErcetLabelNotConnected,
        RsError,
        &[ROOT, SECOND],
        &["623a6954-33ec-4f1a-bb4f-9984e0692d57"],
    );
    label.sheet_specific_path = label.main_item_sheet_path.take();
    let mut names = marker(ErcetDuplicateSheetName, RsWarning, &[ROOT], &[SECOND]);
    names.main_item_sheet_path = None;
    let mut later = marker(ErcetUnknown, RsWarning, &[ROOT], &["deleted-since"]);
    later.error_type = 7777;
    let setup = Setup::new(Fake {
        violations: vec![
            two_sheets,
            label,
            marker(ErcetWireDangling, RsExclusion, &[ROOT], &[]),
            marker(ErcetWireDangling, RsIgnore, &[ROOT], &[]),
            names,
            marker(
                ErcetWireDangling,
                RsWarning,
                &[ROOT],
                &["034634e9-549f-4ce5-b63e-bf0169cac132"],
            ),
            later,
        ],
        ..Default::default()
    });
    let output = setup.here.path().join("erc.json");
    let body = setup.check(json!({ "output": output })).await;
    assert_eq!(body["is_error"], false, "{body:#}");
    let found: Vec<Value> = body["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|found| {
            let items = found["items"].as_array().unwrap();
            let items: Vec<_> = items.iter().map(|item| &item["description"]).collect();
            json!([found["rule"], found["severity"], found["sheet"], items])
        })
        .collect();
    assert_eq!(
        json!(found),
        json!([
            [
                "pin_to_pin",
                "error",
                "/ampli_ht_horizontal/",
                ["symbol RV301 pin 1", "symbol P102 pin 1"]
            ],
            [
                "label_dangling",
                "error",
                "/ampli_ht_horizontal/",
                ["label 'RENAMED'"]
            ],
            [
                "duplicate_sheet_names",
                "warning",
                "/",
                ["sheet 'ampli_ht_horizontal'"]
            ],
            ["wire_dangling", "warning", "/", ["wire"]],
            [
                "unknown_check_7777",
                "warning",
                "/",
                ["not found on its sheet after the check"]
            ],
        ])
    );
    let first = &body["violations"][0];
    assert_eq!(first["description"], "KiCad's words: symbol RV301 pin 1");
    assert_eq!(body["violations"][4]["description"], "KiCad's words");
    assert_eq!((&first["x"], &first["y"]), (&json!(54.61), &json!(63.5)));
    assert_eq!(
        first["items"][0]["uuid"],
        "0096e1bb-61bf-49dc-a2ee-7b2453e86da5"
    );
    assert_eq!(first["items"][1].get("x"), None, "{first:#}");
    assert_eq!((&body["errors"], &body["warnings"]), (&json!(2), &json!(3)));
    assert_eq!(body["coordinates"]["status"], "verbatim");

    assert_eq!(body["source"], "ipc");
    assert_eq!(body["sources"], json!({ "schematic": "ipc", "erc": "ipc" }));
    let evidence = &body["source_evidence"];
    assert_eq!(evidence["schematic"], json!(setup.schematic()));
    assert_eq!(evidence["excludes_unsaved_editor_state"], false);
    let detail = evidence["detail"].as_str().unwrap();
    assert!(detail.ends_with("as read after the check."), "{detail}");
    let written: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(written["source_evidence"], *evidence);

    // Each sheet is read once, the root also as the first, and nothing is saved.
    let asked = setup.asked();
    let sheets = asked.iter().filter(|name| *name == "SaveDocumentToString");
    assert_eq!(sheets.count(), 3, "{asked:?}");
}

#[tokio::test]
async fn kicad_10_and_a_schematic_that_is_not_open_are_refused_before_an_erc() {
    let refused = async |fake| {
        let setup = Setup::new(fake);
        let body = setup.check(json!({})).await;
        assert_eq!(body["is_error"], true, "{body:#}");
        assert!(!setup.asked().contains(&"StartErcTask".to_owned()));
        let root = |name: &str| setup.here.path().join(name).display().to_string();
        (
            body,
            root("complex_hierarchy.kicad_sch"),
            root("other.kicad_sch"),
        )
    };
    let (body, ..) = refused(Fake {
        version: (10, 0),
        ..Default::default()
    })
    .await;
    assert_eq!(body["error"]["kind"], "unsupported_capability", "{body:#}");
    assert_eq!(body["error"]["kicad_version"], "10.0.0");
    let text = body["message"].as_str().unwrap();
    assert!(text.contains("needs KiCad 11"), "{text}");

    for open in [Err(ApiStatusCode::AsUnhandled), Ok("other")] {
        let (body, requested, other) = refused(Fake {
            open,
            ..Default::default()
        })
        .await;
        assert_eq!(body["error"]["kind"], "wrong_document", "{body:#}");
        assert_eq!(body["error"]["requested"], json!(requested));
        let (listed, named) = match open {
            Err(_) => (json!([]), "no schematic"),
            Ok(_) => (json!([other]), other.as_str()),
        };
        assert_eq!(body["error"]["open_documents"], listed);
        let text = body["message"].as_str().unwrap();
        let start =
            format!("KiCad does not have {requested} open. It has {named} open. No ERC was run.");
        assert!(text.starts_with(&start), "{text}");
    }
}

#[tokio::test]
async fn an_erc_kicad_does_not_start_or_finish_is_refused_with_its_reason() {
    let refusing = |status| Fake {
        refuses: Some(status),
        ..Default::default()
    };
    let loading = Fake {
        open: Err(ApiStatusCode::AsNotReady),
        ..Default::default()
    };
    let cancelled = Fake {
        ends: (TaskState::TsCancelled, "cancelled by user"),
        ..Default::default()
    };
    for (fake, kind, message) in [
        (loading, "plan_blocked", "refused"),
        (cancelled, "plan_blocked", "its ERC: cancelled by user."),
        (refusing(ApiStatusCode::AsBusy), "plan_blocked", "refused"),
        (
            refusing(ApiStatusCode::AsBadRequest),
            "handler_error",
            "refused",
        ),
    ] {
        let body = Setup::new(fake).check(json!({})).await;
        assert_eq!(body["is_error"], true, "{body:#}");
        assert_eq!(body["error"]["kind"], kind, "{body:#}");
        let text = body["message"].as_str().unwrap();
        assert!(text.contains(message), "{text}");
    }
}

#[test]
fn an_erc_that_outlasts_the_limit_is_an_error_that_says_it_may_still_run() {
    let unfinished = CheckUnfinished {
        check: "ERC",
        limit: std::time::Duration::from_secs(1),
    };
    let result = ended(unfinished.into()).unwrap().unwrap_err();
    assert!(result.is_error);
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "handler_error", "{body:#}");
    assert_eq!(
        body["message"],
        "KiCad may still be running the ERC, which does not change the schematic: \
         KiCad's ERC had not finished after 1s"
    );
}

#[tokio::test]
async fn an_unreachable_kicad_is_refused() {
    let endpoint = crate::tools::IpcEndpoint::Address("inproc://copperpour-no-live-erc".into());
    let refused = with_ipc_classified(endpoint, |client| check_open(client, Path::new("a")));
    let failure = refused.await.unwrap().unwrap_err();
    let body = result_json(&failed(&failure, &ERC));
    assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");
    assert_eq!(body["error"]["editor"], "schematic");
}

#[tokio::test]
async fn false_checks_the_saved_file() {
    let setup = Setup::new(Fake::default());
    let body = setup.check(json!({ "live_schematic": false })).await;
    // Only that check needs the kicad-cli which is not there.
    assert_eq!(body["is_error"], true, "{body:#}");
    assert_eq!(setup.asked(), [""; 0]);
}

#[test]
fn every_check_of_a_project_file_has_its_key() {
    let keys: Vec<String> = (0..=ErcErrorType::ErcetLibPartNotReleased as i32)
        .map(rule)
        .collect();
    for check in ERC_CHECKS {
        assert!(keys.iter().any(|key| key == check), "{check}");
    }
}
