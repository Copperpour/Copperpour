//! Served-dispatch checks of `expand_copper_layers` against a fake KiCad that
//! changes its layer set as `handleSetBoardEnabledLayers` does: copper comes
//! from the count alone, and a non-copper layer the request omits is disabled.

use super::*;
use crate::mcp::handler::McpHandler;
use crate::test_support::{MockIpcServer, RecordingCaptureSink};
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi::board::commands::{
    BoardEnabledLayersResponse, SetBoardEnabledLayers,
};
use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
use prost::Message;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOOL: &str = "expand_copper_layers";
const SAVED: &str = "not a board: the tool must never read or write the file";
const TECHNICAL: [&str; 6] = [
    "F.SilkS",
    "B.Mask",
    "Dwgs.User",
    "Edge.Cuts",
    "Margin",
    "User.1",
];

fn id(name: &str) -> i32 {
    try_layer_from_name(name).unwrap() as i32
}

fn copper(count: u32) -> BTreeSet<i32> {
    (1..count - 1)
        .map(|inner| id(&format!("In{inner}.Cu")))
        .chain([id("F.Cu"), id("B.Cu")])
        .collect()
}

fn technical() -> BTreeSet<i32> {
    TECHNICAL.iter().map(|name| id(name)).collect()
}

/// What KiCad does with the one change request it gets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Applies,
    /// Accepts it and changes nothing.
    Ignores,
    /// Applies it and disables `User.1` as well.
    DropsUserLayer,
    /// Applies it, then answers no layer query.
    HidesTheResult,
    /// Applies it, but its answer carries no status.
    LosesTheReply,
    Unsupported,
}

struct Editor {
    count: u32,
    technical: BTreeSet<i32>,
    change: Change,
    sent: Vec<SetBoardEnabledLayers>,
    /// How long KiCad takes over each request.
    delay: Duration,
}

impl Editor {
    fn layers(&self) -> Option<prost_types::Any> {
        if self.change == Change::HidesTheResult && !self.sent.is_empty() {
            return None;
        }
        Some(pack_any(
            &BoardEnabledLayersResponse {
                copper_layer_count: self.count,
                layers: copper(self.count)
                    .into_iter()
                    .chain(self.technical.iter().copied())
                    .collect(),
            },
            "kiapi.board.commands.BoardEnabledLayersResponse",
        ))
    }

    fn set(&mut self, request: SetBoardEnabledLayers) {
        if !matches!(self.change, Change::Ignores | Change::Unsupported) {
            self.count = request.copper_layer_count;
            let requested: BTreeSet<i32> = request.layers.iter().copied().collect();
            self.technical.retain(|layer| requested.contains(layer));
            if self.change == Change::DropsUserLayer {
                self.technical.remove(&id("User.1"));
            }
        }
        self.sent.push(request);
    }
}

struct Scene {
    _dir: tempfile::TempDir,
    path: PathBuf,
    editor: Arc<Mutex<Editor>>,
    _server: MockIpcServer,
    handler: McpHandler,
    captured: Arc<RecordingCaptureSink>,
}

impl Scene {
    async fn new(count: u32, change: Change) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, SAVED).unwrap();
        let editor = Arc::new(Mutex::new(Editor {
            count,
            technical: technical(),
            change,
            sent: Vec::new(),
            delay: Duration::ZERO,
        }));
        let (changed, held) = (editor.clone(), editor.clone());
        let server = spawn_kicad_holding_board_with_reply_override(
            &path,
            Vec::new(),
            move |command| {
                let delay = changed.lock().unwrap().delay;
                std::thread::sleep(delay);
                if !command.type_url.ends_with("SetBoardEnabledLayers") {
                    return None;
                }
                let mut editor = changed.lock().unwrap();
                editor.set(SetBoardEnabledLayers::decode(command.value.as_slice()).unwrap());
                let status = match editor.change {
                    Change::LosesTheReply => None,
                    Change::Unsupported => Some(ApiStatusCode::AsUnhandled),
                    _ => Some(ApiStatusCode::AsOk),
                };
                Some(ApiResponse {
                    status: status.map(|status| ApiResponseStatus {
                        status: status as i32,
                        error_message: String::new(),
                    }),
                    ..Default::default()
                })
            },
            move |command| {
                command
                    .type_url
                    .ends_with("GetBoardEnabledLayers")
                    .then(|| held.lock().unwrap().layers())
                    .flatten()
            },
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().into(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let captured = RecordingCaptureSink::install(&handler);
        Self {
            _dir: dir,
            path,
            editor,
            _server: server,
            handler,
            captured,
        }
    }

    /// The tool through the served `tools/call`: whether it failed, and its body.
    async fn call(&self, mut args: Value) -> (bool, Value) {
        if args.get("board").is_none() {
            args["board"] = json!(self.path);
        }
        let result = self
            .handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": TOOL, "arguments": args}}))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&self.path).unwrap(),
            SAVED,
            "the saved file changed"
        );
        let text = result["content"][0]["text"].as_str().unwrap();
        (
            result["isError"] == true,
            serde_json::from_str(text).unwrap(),
        )
    }

    fn sent(&self) -> usize {
        self.editor.lock().unwrap().sent.len()
    }
}

#[tokio::test]
async fn a_dry_run_is_the_default_and_sends_no_change() {
    let scene = Scene::new(2, Change::Applies).await;
    let (failed, plan) = scene
        .call(json!({"copper_layer_count": 4, "expected_copper_layer_count": 2}))
        .await;
    assert!(!failed, "{plan}");
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["previous_copper_layer_count"], 2);
    assert_eq!(plan["copper_layer_count"], 4);
    assert_eq!(plan["added_layers"], json!(["In1.Cu", "In2.Cu"]));
    assert_eq!(scene.sent(), 0);
}

#[tokio::test]
async fn an_expansion_keeps_every_enabled_layer_and_reports_the_readback() {
    for (from, to, added) in [
        (2, 4, json!(["In1.Cu", "In2.Cu"])),
        (4, 8, json!(["In3.Cu", "In4.Cu", "In5.Cu", "In6.Cu"])),
    ] {
        let scene = Scene::new(from, Change::Applies).await;
        let (failed, done) = scene
            .call(
                json!({"copper_layer_count": to, "expected_copper_layer_count": from,
                "dry_run": false}),
            )
            .await;
        assert!(!failed, "{done}");
        assert_eq!(done["dry_run"], false);
        assert_eq!(done["previous_copper_layer_count"], from);
        assert_eq!(done["copper_layer_count"], to);
        assert_eq!(done["added_layers"], added, "{done}");
        assert_eq!(done["saved"], false);
        assert_eq!(done["outcome"]["status"], "complete");
        let enabled = done["enabled_layers"].as_array().unwrap();
        for layer in TECHNICAL {
            assert!(enabled.contains(&json!(layer)), "{layer}: {done}");
        }

        let editor = scene.editor.lock().unwrap();
        assert_eq!(editor.sent.len(), 1);
        assert_eq!(editor.count, to);
        assert_eq!(editor.technical, technical());
    }
}

/// Slow answers make the requests of two unserialized calls alternate, so both
/// would read two layers and the later change would remove the earlier one's.
#[tokio::test]
async fn of_two_overlapping_expansions_the_second_is_stale() {
    let scene = Scene::new(2, Change::Applies).await;
    scene.editor.lock().unwrap().delay = Duration::from_millis(50);
    let expand_to = |count: u32| {
        scene.call(
            json!({"copper_layer_count": count, "expected_copper_layer_count": 2,
            "dry_run": false}),
        )
    };
    let (six, four) = tokio::join!(expand_to(6), expand_to(4));
    let (done, refused) = if six.0 { (four, six) } else { (six, four) };
    assert!(!done.0, "{}", done.1);
    assert!(refused.0, "both expansions were applied: {}", refused.1);
    assert_eq!(refused.1["error"]["kind"], "stale_target", "{}", refused.1);
    assert_eq!(scene.sent(), 1);
    let count = scene.editor.lock().unwrap().count;
    assert_eq!(done.1["copper_layer_count"], count);
}

#[tokio::test]
async fn a_request_that_cannot_expand_the_open_board_is_refused_before_any_change() {
    let scene = Scene::new(4, Change::Applies).await;
    for (args, kind) in [
        // Types and bounds, through the served schema.
        (
            json!({"copper_layer_count": 7, "expected_copper_layer_count": 4}),
            "invalid_argument",
        ),
        (
            json!({"copper_layer_count": 34, "expected_copper_layer_count": 4}),
            "invalid_argument",
        ),
        (
            json!({"copper_layer_count": "6", "expected_copper_layer_count": 4}),
            "invalid_argument",
        ),
        (json!({"copper_layer_count": 6}), "invalid_argument"),
        (
            json!({"copper_layer_count": 6, "expected_copper_layer_count": 4,
                "dry_run": "false"}),
            "invalid_argument",
        ),
        // Shrinking, and no change at all.
        (
            json!({"copper_layer_count": 4, "expected_copper_layer_count": 6,
                "dry_run": false}),
            "invalid_argument",
        ),
        (
            json!({"copper_layer_count": 4, "expected_copper_layer_count": 4,
                "dry_run": false}),
            "invalid_argument",
        ),
        // The open board has four layers, not two.
        (
            json!({"copper_layer_count": 6, "expected_copper_layer_count": 2,
                "dry_run": false}),
            "stale_target",
        ),
        (
            json!({"board": "/elsewhere/other.kicad_pcb", "copper_layer_count": 6,
                "expected_copper_layer_count": 4, "dry_run": false}),
            "wrong_document",
        ),
    ] {
        let (failed, refusal) = scene.call(args.clone()).await;
        assert!(failed, "{args}: {refusal}");
        assert_eq!(refusal["error"]["kind"], kind, "{args}: {refusal}");
    }
    assert_eq!(scene.sent(), 0);
    assert!(scene.captured.captured().is_empty());
}

/// The handler checks what the schema does, for a caller that bypasses it.
#[test]
fn a_direct_call_gets_the_same_count_checks() {
    for (count, expected, field) in [
        (5, 2, "copper_layer_count"),
        (34, 2, "copper_layer_count"),
        (4, 3, "expected_copper_layer_count"),
        (4, 0, "expected_copper_layer_count"),
        (4, 4, "copper_layer_count"),
    ] {
        let refusal =
            parse(&json!({"copper_layer_count": count, "expected_copper_layer_count": expected}))
                .unwrap_err();
        let body = crate::test_support::body_of(&refusal);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
    }
}

#[tokio::test]
async fn a_kicad_without_the_command_is_an_unsupported_capability() {
    let scene = Scene::new(2, Change::Unsupported).await;
    let (failed, refusal) = scene
        .call(
            json!({"copper_layer_count": 4, "expected_copper_layer_count": 2,
            "dry_run": false}),
        )
        .await;
    assert!(failed, "{refusal}");
    assert_eq!(refusal["error"]["kind"], "unsupported_capability");
    assert_eq!(refusal["outcome"]["status"], "failed");
    assert_eq!(scene.editor.lock().unwrap().count, 2);
    assert!(scene.captured.captured().is_empty());
}

#[tokio::test]
async fn a_change_the_board_does_not_prove_is_uncertain_and_sent_once() {
    for (change, kind) in [
        (Change::Ignores, "mutation_outcome_uncertain"),
        (Change::DropsUserLayer, "mutation_outcome_uncertain"),
        (Change::HidesTheResult, "mutation_outcome_uncertain"),
        (Change::LosesTheReply, "ipc_outcome_unknown"),
    ] {
        let scene = Scene::new(2, change).await;
        let (failed, body) = scene
            .call(
                json!({"copper_layer_count": 4, "expected_copper_layer_count": 2,
                "dry_run": false}),
            )
            .await;
        assert!(failed, "{change:?}: {body}");
        assert_eq!(body["error"]["kind"], kind, "{change:?}: {body}");
        assert_eq!(body["outcome"]["status"], "uncertain", "{change:?}: {body}");
        assert_eq!(body["outcome"]["retry"]["safe"], false, "{change:?}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("before retrying"), "{change:?}: {message}");
        assert_eq!(scene.sent(), 1, "{change:?}");
    }
}
