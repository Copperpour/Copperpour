//! Saved-schematic writes while a mock KiCad API server holds a schematic
//! without its editor lock, as KiCad 11's `kicad-cli api-server` does (#1883).

use crate::mcp::handler::McpHandler;
use crate::test_support::{MockIpcServer, core_fixture, nested_pages_project, result_json};
use crate::test_support::{served_call, text_of};
use crate::tools::ServerConfig;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi::{
    common::{
        ApiResponse, ApiResponseStatus, ApiStatusCode,
        commands::GetOpenDocumentsResponse,
        types::{DocumentSpecifier, DocumentType, ProjectSpecifier},
    },
    schematic::{
        commands::{GetSchematicHierarchy, SchematicHierarchyResponse},
        types::SheetInstance,
    },
};
use prost::Message;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A KiCad and the commands it was asked.
struct Kicad {
    server: MockIpcServer,
    asked: Arc<Mutex<Vec<String>>>,
}

/// Each open schematic's project folder and root sheet, or how KiCad refuses
/// to say.
type Open = Result<Vec<(PathBuf, SheetInstance)>, ApiStatusCode>;

impl Kicad {
    fn new(open: Open) -> Self {
        Self::at(None, open)
    }

    fn at(address: Option<String>, open: Open) -> Self {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let respond = move |request: copperpour_ipc::proto::kiapi::common::ApiRequest| {
            let command = request.message.unwrap();
            let name = command.type_url.rsplit('.').next().unwrap();
            seen.lock().unwrap().push(name.to_owned());
            let (status, message) = match answer(&open, name, &command.value) {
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
        };
        let server = match address {
            Some(address) => MockIpcServer::spawn_at(address, respond),
            None => MockIpcServer::spawn("open-in-kicad", respond),
        };
        Self { server, asked }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn answer(open: &Open, name: &str, request: &[u8]) -> Result<prost_types::Any, ApiStatusCode> {
    let open = open.as_ref().map_err(|status| *status)?;
    let project = |folder: &Path| ProjectSpecifier {
        name: "open".into(),
        // With the separator at its end, as KiCad gives it.
        path: folder.join("").display().to_string(),
    };
    Ok(match name {
        "GetOpenDocuments" => pack_any(
            &GetOpenDocumentsResponse {
                documents: open
                    .iter()
                    .map(|(folder, _)| DocumentSpecifier {
                        r#type: DocumentType::DoctypeSchematic as i32,
                        project: Some(project(folder)),
                        identifier: None,
                    })
                    .collect(),
            },
            "kiapi.common.commands.GetOpenDocumentsResponse",
        ),
        "GetSchematicHierarchy" => {
            let asked = GetSchematicHierarchy::decode(request).unwrap();
            let asked = asked.document.unwrap().project;
            let (_, root) = open
                .iter()
                .find(|(folder, _)| asked == Some(project(folder)))
                .unwrap();
            pack_any(
                &SchematicHierarchyResponse {
                    top_level_sheets: vec![root.clone()],
                    ..Default::default()
                },
                "kiapi.schematic.commands.SchematicHierarchyResponse",
            )
        }
        _ => return Err(ApiStatusCode::AsUnhandled),
    })
}

fn sheet(filename: &str, children: Vec<SheetInstance>) -> SheetInstance {
    SheetInstance {
        filename: filename.into(),
        children,
        ..Default::default()
    }
}

/// `nested_pages` with its `bank` and `cell` sheets in the folder `sub`, as
/// KiCad names them: `cell` relative to `bank`, and each placed twice.
fn nested(folder: &Path) -> SheetInstance {
    nested_pages_project(folder);
    std::fs::create_dir(folder.join("sub")).unwrap();
    for name in ["bank.kicad_sch", "cell.kicad_sch"] {
        std::fs::rename(folder.join(name), folder.join("sub").join(name)).unwrap();
    }
    let root = folder.join("nested_pages.kicad_sch");
    let source = std::fs::read_to_string(&root).unwrap();
    std::fs::write(
        root,
        source.replace("\"bank.kicad_sch\"", "\"sub/bank.kicad_sch\""),
    )
    .unwrap();
    let cell = || sheet("cell.kicad_sch", vec![]);
    let bank = || sheet("sub/bank.kicad_sch", vec![cell(), cell()]);
    sheet("nested_pages.kicad_sch", vec![bank(), bank()])
}

async fn handler(ipc_address: &str, kicad_cli: &str) -> McpHandler {
    crate::test_handler(ServerConfig {
        eager_toolsets: true,
        auto_load_toolsets: true,
        kicad_cli: kicad_cli.to_owned(),
        ipc_address: ipc_address.to_owned(),
        ..Default::default()
    })
    .await
    .unwrap()
}

/// Add a label to `schematic`: the refusal, or `None` when it was written.
async fn add_label(handler: &McpHandler, schematic: &Path) -> Option<Value> {
    let label = json!({ "net": "GUARDED", "x": 50.8, "y": 50.8, "label_type": "global_label" });
    write(handler, "add_schematic_net_label", schematic, label).await
}

/// Change `schematic` with `tool`: the refusal, or `None` when it was written.
async fn write(
    handler: &McpHandler,
    tool: &str,
    schematic: &Path,
    mut args: Value,
) -> Option<Value> {
    args["schematic"] = json!(schematic);
    let before = std::fs::read_to_string(schematic).unwrap();
    let result = served_call(handler, tool, args).await;
    let after = std::fs::read_to_string(schematic).unwrap();
    if !result.is_error {
        assert_ne!(after, before, "{tool}: {}", text_of(&result));
        return None;
    }
    assert_eq!(after, before, "a refusal writes nothing");
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "conflict", "{tool}: {body}");
    let named = body["error"]["paths"][0].as_str().unwrap();
    assert_eq!(Path::new(named).file_name(), schematic.file_name());
    Some(body)
}

#[tokio::test]
async fn every_sheet_kicad_holds_is_refused_after_one_query() {
    let here = tempfile::tempdir().unwrap();
    let root = nested(here.path());
    for name in [
        "nested_pages.kicad_sch",
        "sub/bank.kicad_sch",
        "sub/cell.kicad_sch",
    ] {
        let kicad = Kicad::new(Ok(vec![(here.path().into(), root.clone())]));
        let handler = handler(kicad.server.address(), "").await;
        let refusal = add_label(&handler, &here.path().join(name)).await;
        let refusal = refusal
            .unwrap_or_else(|| panic!("{name} was written"))
            .to_string();
        assert!(refusal.contains("KiCad's API server has"), "{refusal}");
        assert_eq!(kicad.asked(), ["GetOpenDocuments", "GetSchematicHierarchy"]);
    }
}

#[tokio::test]
async fn a_schematic_open_beside_another_is_refused() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let open = [&first, &second].map(|here| (here.path().to_path_buf(), nested(here.path())));
    let kicad = Kicad::new(Ok(open.into()));
    let handler = handler(kicad.server.address(), "").await;
    let bank = second.path().join("sub/bank.kicad_sch");
    assert!(add_label(&handler, &bank).await.is_some());
}

/// KiCad loads the file the project's text variables name, and lists the name
/// as written.
#[tokio::test]
async fn a_sheet_named_with_text_variables_is_refused() {
    let here = tempfile::tempdir().unwrap();
    nested(here.path());
    std::fs::write(
        here.path().join("open.kicad_pro"),
        r#"{"text_variables":{"SUBDIR":"sub"}}"#,
    )
    .unwrap();
    let held = here.path().join("sub/open_bank.kicad_sch");
    std::fs::rename(here.path().join("sub/bank.kicad_sch"), &held).unwrap();
    let bank = sheet("${SUBDIR}/${PROJECTNAME}_bank.kicad_sch", vec![]);
    let root = sheet("nested_pages.kicad_sch", vec![bank]);
    let kicad = Kicad::new(Ok(vec![(here.path().into(), root)]));
    let handler = handler(kicad.server.address(), "").await;
    assert!(add_label(&handler, &held).await.is_some());
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_to_a_sheet_kicad_holds_is_refused() {
    let here = tempfile::tempdir().unwrap();
    let kicad = Kicad::new(Ok(vec![(here.path().into(), nested(here.path()))]));
    let handler = handler(kicad.server.address(), "").await;
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(here.path(), elsewhere.path().join("link")).unwrap();
    let cell = elsewhere.path().join("link/sub/cell.kicad_sch");
    assert!(add_label(&handler, &cell).await.is_some());
}

/// The answer covers every write of the call, which for an allowed one asks
/// several times whether the file is closed.
#[tokio::test]
async fn a_file_outside_the_open_hierarchy_is_written_after_one_query() {
    let here = tempfile::tempdir().unwrap();
    let kicad = Kicad::new(Ok(vec![(here.path().into(), nested(here.path()))]));
    let handler = handler(kicad.server.address(), "").await;
    let other = here.path().join("other.kicad_sch");
    std::fs::copy(here.path().join("sub/cell.kicad_sch"), &other).unwrap();
    assert_eq!(add_label(&handler, &other).await, None);
    assert_eq!(kicad.asked(), ["GetOpenDocuments", "GetSchematicHierarchy"]);
}

/// KiCad 10, and KiCad 11 with the project manager or a board alone, have no
/// handler for schematic documents.
#[cfg(unix)]
#[tokio::test]
async fn a_kicad_without_an_open_schematic_allows_the_write() {
    let here = tempfile::tempdir().unwrap();
    nested(here.path());
    let kicad = Kicad::new(Err(ApiStatusCode::AsUnhandled));
    let cli = kicad_cli(here.path(), "11.0.0");
    let handler = handler(kicad.server.address(), &cli).await;
    let root = here.path().join("nested_pages.kicad_sch");
    assert_eq!(add_label(&handler, &root).await, None);
    assert_eq!(kicad.asked(), ["GetOpenDocuments"]);
}

/// A kicad-cli of `version`, which tells how an unanswered question counts.
#[cfg(unix)]
fn kicad_cli(folder: &Path, version: &str) -> String {
    let cli = folder.join("kicad-cli");
    crate::test_support::write_executable_script(&cli, format!("#!/bin/sh\necho {version}\n"));
    cli.display().to_string()
}

/// KiCad 10 locks each schematic it holds, so its silence refuses nothing.
#[cfg(unix)]
#[tokio::test]
async fn only_a_kicad_11_that_does_not_say_refuses_the_write() {
    for (version, refused) in [("10.0.8", false), ("unknown", false), ("11.0.0", true)] {
        let here = tempfile::tempdir().unwrap();
        nested(here.path());
        let root = here.path().join("nested_pages.kicad_sch");
        let cli = kicad_cli(here.path(), version);
        let loading = Kicad::new(Err(ApiStatusCode::AsNotReady));
        // A frozen KiCad accepts the connection and sends nothing.
        let socket = here.path().join("api.sock");
        let _frozen = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let frozen = format!("ipc://{}", socket.display());
        for address in [loading.server.address(), &frozen] {
            let handler = handler(address, &cli).await;
            let refusal = add_label(&handler, &root).await;
            assert_eq!(refusal.is_some(), refused, "{version}: {refusal:?}");
            if let Some(refusal) = refusal {
                let message = refusal["message"].as_str().unwrap();
                assert!(message.contains("KiCad did not answer"), "{message}");
                assert!(message.contains("close or restart it"), "{message}");
            }
        }
    }
}

/// A KiCad that was killed leaves its socket file behind.
#[cfg(unix)]
#[tokio::test]
async fn a_socket_without_a_kicad_allows_the_write() {
    let here = tempfile::tempdir().unwrap();
    nested(here.path());
    let socket = here.path().join("api.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    let cli = kicad_cli(here.path(), "11.0.0");
    let root = here.path().join("nested_pages.kicad_sch");
    // No address at all is an installation without a running KiCad.
    for address in [format!("ipc://{}", socket.display()), String::new()] {
        let handler = handler(&address, &cli).await;
        assert_eq!(add_label(&handler, &root).await, None, "{address}");
    }
}

/// `create_schematic` writes its file twice.
#[cfg(unix)]
#[tokio::test]
async fn a_new_file_needs_no_answer() {
    let here = tempfile::tempdir().unwrap();
    let kicad = Kicad::new(Err(ApiStatusCode::AsNotReady));
    let cli = kicad_cli(here.path(), "11.0.0");
    let handler = handler(kicad.server.address(), &cli).await;
    let new = here.path().join("new.kicad_sch");
    let result = served_call(&handler, "create_schematic", json!({ "path": new })).await;
    assert!(!result.is_error, "{}", text_of(&result));
}

/// Tools that write on a blocking thread or word their own refusals.
#[tokio::test]
async fn every_way_of_writing_is_refused_alike() {
    for (tool, args) in [
        ("annotate_schematic", json!({})),
        ("delete_schematic_component", json!({ "reference": "C4" })),
    ] {
        let here = tempfile::tempdir().unwrap();
        let root = nested(here.path());
        let cell = here.path().join("sub/cell.kicad_sch");
        let source = std::fs::read_to_string(&cell).unwrap();
        std::fs::write(&cell, source.replace("\"R7\"", "\"R?\"")).unwrap();
        for (open, refused) in [(vec![(here.path().into(), root)], true), (vec![], false)] {
            let kicad = Kicad::new(Ok(open));
            let handler = handler(kicad.server.address(), "").await;
            let refusal = write(&handler, tool, &cell, args.clone()).await;
            assert_eq!(refusal.is_some(), refused, "{tool}: {refusal:?}");
        }
    }
}

/// A move between sheets plans first and has its own check of each sheet.
#[cfg(unix)]
#[tokio::test]
async fn a_move_between_sheets_is_refused_when_kicad_11_does_not_say() {
    use crate::tools::sch_transfer::test_support::{host_fixture, snapshot};
    let (dir, _, args, _) = host_fixture(None);
    let bin = tempfile::tempdir().unwrap();
    let kicad = Kicad::new(Err(ApiStatusCode::AsNotReady));
    let handler = handler(kicad.server.address(), &kicad_cli(bin.path(), "11.0.0")).await;
    let before = snapshot(dir.path());
    let result = served_call(&handler, "move_schematic_objects_between_sheets", args).await;
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("KiCad did not answer"), "{message}");
    assert_eq!(snapshot(dir.path()), before);
}

/// A move named by one project also checks the sheets of the others that share
/// its two sheets.
#[tokio::test]
async fn a_shared_move_is_refused_when_kicad_holds_the_other_project() {
    let (dir, args) = crate::tools::sch_transfer::shared_sheet_tests::shared_move();
    let open = sheet("beta.kicad_sch", vec![]);
    let kicad = Kicad::new(Ok(vec![(dir.path().into(), open)]));
    let handler = handler(kicad.server.address(), "").await;
    let sheets = ["alpha", "beta", "shared", "sub"]
        .map(|name| dir.path().join(name).with_extension("kicad_sch"));
    let read = || sheets.each_ref().map(|path| std::fs::read(path).unwrap());
    let before = read();
    let result = served_call(&handler, "move_schematic_objects_between_sheets", args).await;
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    let paths = body["error"]["paths"].to_string();
    assert!(paths.contains("beta.kicad_sch"), "{body}");
    assert_eq!(read(), before);
}

/// Windows opens `ROOT.KICAD_SCH` and `root.kicad_sch` alike.
#[tokio::test]
async fn the_case_of_the_extension_does_not_matter() {
    let here = tempfile::tempdir().unwrap();
    nested(here.path());
    let held = here.path().join("LOUD.KICAD_SCH");
    std::fs::rename(here.path().join("sub/cell.kicad_sch"), &held).unwrap();
    let open = sheet("LOUD.KICAD_SCH", vec![]);
    let kicad = Kicad::new(Ok(vec![(here.path().into(), open)]));
    let handler = handler(kicad.server.address(), "").await;
    assert!(add_label(&handler, &held).await.is_some());
}

/// `apply_schematic_cleanup` writes on a blocking thread.
#[tokio::test]
async fn a_write_on_a_blocking_thread_is_refused() {
    let here = tempfile::tempdir().unwrap();
    for name in ["crowded.kicad_sch", "crowded.kicad_pro"] {
        let source = core_fixture(Path::new("region_cleanup_kicad10/crowded").join(name));
        std::fs::copy(source, here.path().join(name)).unwrap();
    }
    let open = sheet("crowded.kicad_sch", vec![]);
    let kicad = Kicad::new(Ok(vec![(here.path().into(), open)]));
    let handler = handler(kicad.server.address(), "").await;
    let path = here.path().join("crowded.kicad_sch");
    let before = std::fs::read(&path).unwrap();
    let mut args = json!({ "schematic": path, "x1": 0, "y1": 0, "x2": 200, "y2": 200 });
    let plan = served_call(&handler, "plan_schematic_cleanup", args.clone()).await;
    args["revision"] = result_json(&plan)["revision"].clone();
    let result = served_call(&handler, "apply_schematic_cleanup", args).await;
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("KiCad's API server has"), "{message}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// With no configured address every socket is asked, so a board editor beside
/// the schematic's server hides nothing.
#[cfg(unix)]
#[tokio::test]
async fn each_detected_kicad_is_asked() {
    let here = tempfile::tempdir().unwrap();
    let sockets = here.path().join("kicad");
    std::fs::create_dir(&sockets).unwrap();
    let address = |name: &str| Some(format!("ipc://{}", sockets.join(name).display()));
    let _board = Kicad::at(address("api.sock"), Err(ApiStatusCode::AsUnhandled));
    let open = vec![(here.path().to_path_buf(), nested(here.path()))];
    let own = format!("api-{}.sock", std::process::id());
    let _schematic = Kicad::at(address(&own), Ok(open));
    let handler = handler("", "").await;
    handler.enable_ipc_rediscovery();
    handler.set_ipc_kicad_dir_for_test(sockets.clone());
    let root = here.path().join("nested_pages.kicad_sch");
    assert!(add_label(&handler, &root).await.is_some());
}
