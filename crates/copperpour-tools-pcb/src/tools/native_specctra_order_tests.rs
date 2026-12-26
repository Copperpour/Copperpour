//! Served #72 acceptance through authenticated HTTP bridge and IPC doubles.
use super::*;
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::{
    ItemStore, spawn_kicad_holding_board_with_reply_override, spawn_kicad_holding_items,
};
use copperpour_ipc::builders::{distance, net, pack_any, vec2};
use copperpour_ipc::proto::kiapi;
use prost::Message;
use serde_json::Value;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

const CIRCLE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_native_circle.kicad_pcb");
const CIRCLE_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_native_circle.native-kicad-10.dsn"
);
/// KiCad 11.0.0-rc1's `RunBoardJobExportSpecctraDsn` of the same board.
const CIRCLE_DSN_11: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_native_circle.native-kicad-11.dsn"
);
const SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_native_circle.native-kicad-10.freerouting-2.5.0.ses"
);
/// The circle board with its right edge ending 1 mm short of the bottom edge: the Rust
/// writer refuses the open outline, which the mocked native export does not read.
fn open_outline() -> &'static str {
    Box::leak(
        CIRCLE
            .replacen("(end 130 70)", "(end 130 71)", 1)
            .into_boxed_str(),
    )
}
const APPLIED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_native_circle.native-applied.kicad_pcb"
);
/// KiCad's stock JST SH `1MP` connector, whose two pads share the number
/// `MP` (#338), and KiCad's native DSN of it exported while KiCad held those
/// pads in the order the saved file does not have: it names them unlike
/// Copperpour's UUID order (#386).
const DUPLICATE_MP: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.kicad_pcb");
const DUPLICATE_MP_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.native-kicad-10-reordered.dsn"
);
const DUPLICATE_MP_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.native-kicad-10-reordered.freerouting-2.6.0.ses"
);
const DUPLICATE_MP_APPLIED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.native-kicad-10-reordered.applied.kicad_pcb"
);
/// KiCad's board and native DSN with both `MP` pads at one position.
const DUPLICATE_MP_STACKED: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_stacked.kicad_pcb");
const DUPLICATE_MP_STACKED_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_stacked.native-kicad-10.dsn"
);
const RECT: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
const RECT_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_two_resistors.native-kicad-10.dsn"
);
/// Two copies of stock TO-252-2 on front (`TO-252-2`) and back (`TO-252-2::1`),
/// routed with Freerouting 2.6.0 (#462).
const SAME_FP_BOTH_SIDES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.kicad_pcb"
);
const SAME_FP_BOTH_SIDES_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.native-kicad-10.dsn"
);
const SAME_FP_BOTH_SIDES_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.native-kicad-10.freerouting-2.6.0.ses"
);
const SAME_FP_BOTH_SIDES_APPLIED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.native-kicad-10.applied.kicad_pcb"
);
/// Connectors with plated slots, pads whose copper is offset from the hole, two headers
/// and two custom-shape pads whose copper is shared and whose drills differ, and
/// non-plated slots, each with KiCad's native DSN and Freerouting 2.6.0's session. The
/// session of the slots' board is of the Rust writer's own DSN.
const SLOTTED_PADS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slotted_pads.kicad_pcb");
const SLOTTED_PADS_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_slotted_pads.native-kicad-10.dsn"
);
const SLOTTED_PADS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_slotted_pads.native-kicad-10.freerouting-2.6.0.ses"
);
const PAD_OFFSETS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_pad_offsets.kicad_pcb");
const PAD_OFFSETS_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_pad_offsets.native-kicad-10.dsn"
);
const PAD_OFFSETS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_pad_offsets.native-kicad-10.freerouting-2.6.0.ses"
);
const PADSTACK_DRILLS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_padstack_drills.kicad_pcb");
const PADSTACK_DRILLS_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_padstack_drills.native-kicad-10.dsn"
);
const PADSTACK_DRILLS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_padstack_drills.native-kicad-10.freerouting-2.6.0.ses"
);
const CUSTOM_DRILLS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_custom_drills.kicad_pcb");
const CUSTOM_DRILLS_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_custom_drills.native-kicad-10.dsn"
);
const CUSTOM_DRILLS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_custom_drills.native-kicad-10.freerouting-2.6.0.ses"
);
const SLOTTED_HOLES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slotted_holes.kicad_pcb");
const SLOTTED_HOLES_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_slotted_holes.native-kicad-10.dsn"
);
const SLOTTED_HOLES_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_slotted_holes.freerouting-2.6.0.ses"
);
/// Stock footprints with custom-shape pads, a microphone's ground ring and a
/// VQFN's corner pads, and KiCad's native DSN of them (#1465).
const CUSTOM_PADS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_custom_pads.kicad_pcb");
const CUSTOM_PADS_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_custom_pads.native-kicad-10.dsn"
);
/// Freerouting 2.6.0's session for that DSN: wires end on U1's custom pads.
const CUSTOM_PADS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_custom_pads.native-kicad-10.freerouting-2.6.0.ses"
);
/// Stock resistors on the back at angles of more than six digits, and KiCad's native DSN
/// of them (#1917).
const BACK_ANGLES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_back_angles.kicad_pcb");
const BACK_ANGLES_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_back_angles.native-kicad-10.dsn"
);
/// Stock resistors whose pin turns are rounding noise, and KiCad's native DSN of them (#1933).
const TURN_RESIDUE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_pin_turn_residue.kicad_pcb");
const TURN_RESIDUE_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_pin_turn_residue.native-kicad-10.dsn"
);
/// Stock Knowles LGA-5 microphone, whose 0.725 x 0.522 mm pads KiCad's
/// native DSN writes with half-micrometre corners (#1592).
const ODD_RECT_PADS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_odd_rect_pads.kicad_pcb");
const ODD_RECT_PADS_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_odd_rect_pads.native-kicad-10.dsn"
);
/// Nets in two net classes of the same rules, with no net left in Default (#1880).
const IDENTICAL_CLASSES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_identical_classes.kicad_pcb");
const IDENTICAL_CLASSES_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.native-kicad-10.dsn"
);
const UNUSED_VIA_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.other_via.native-kicad-10.dsn"
);
const UNUSED_VIA_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.other_via.native-kicad-10.freerouting-2.6.0.ses"
);
const UNUSED_VIA_APPLIED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.other_via.native-kicad-10.applied.kicad_pcb"
);
/// Both classes with a 0.8004 / 0.4002 mm via, KiCad's native DSN, Freerouting 2.6.0's
/// session and KiCad's import of it (#1935).
const FRACTIONAL_VIA_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.fractional_via.native-kicad-10.dsn"
);
const FRACTIONAL_VIA_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.fractional_via.native-kicad-10.freerouting-2.6.0.ses"
);
const FRACTIONAL_VIA_APPLIED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.fractional_via.native-kicad-10.applied.kicad_pcb"
);
/// Pads whose sizes are not whole micrometres, and KiCad's native DSN of them (#1916).
const FRACTIONAL_PAD_SIZES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_fractional_pad_sizes.kicad_pcb");
const FRACTIONAL_PAD_SIZES_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_fractional_pad_sizes.native-kicad-10.dsn"
);
/// A four-layer board with a stock BGA, and KiCad's native DSN of it (#1579).
const PROTECTED_WIRING: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_protected_wiring.kicad_pcb");
const PROTECTED_WIRING_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_protected_wiring.native-kicad-10.dsn"
);
/// Freerouting 2.6.0's unedited session for that DSN: the BGA's four escape
/// traces are user-fixed, so the session writes each as a wire marked
/// `(type protect)`.
const PROTECTED_WIRING_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_protected_wiring.native-kicad-10.freerouting-2.6.0.ses"
);
/// A clearance rule binds tracks and vias, so the export records it for the
/// router.
const BREAKABLE_RULES: &str = "(version 1)\n(rule \"wide\" (constraint clearance (min 0.3mm)))\n";
/// A rule on a layer named as the board names it, not by its canonical name.
const BOARD_LAYER_NAME_RULES: &str = "(version 1)\n(rule \"silk\" (layer \"F.Silkscreen\") \
     (constraint silk_clearance (min 0.15mm)))\n";
/// That rule with its last parenthesis missing, which the export refuses.
const UNPARSEABLE_RULES: &str = "(version 1)\n(rule \"wide\" (constraint clearance (min 0.3mm))\n";
/// JLCPCB's pad-only floors, which bind nothing a route creates.
const PAD_ONLY_RULES: &str = "(version 1)

(rule \"jlc_pth_annular\"
  (condition \"A.Type == 'Pad' && A.Pad_Type == 'Through-hole'\")
  (constraint annular_width (min 0.18mm)))

(rule \"jlc_npth_min\"
  (condition \"A.Pad_Type == 'NPTH, mechanical'\")
  (constraint hole_size (min 0.5mm)))

(rule \"jlc_silk_to_pad\"
  (condition \"A.Type == 'Pad'\")
  (constraint silk_clearance (min 0.15mm)))
";

fn default_class() -> kiapi::common::project::NetClass {
    kiapi::common::project::NetClass {
        name: "Default".into(),
        board: Some(kiapi::common::project::NetClassBoardSettings {
            clearance: Some(distance(0.2)),
            track_width: Some(distance(0.2)),
            via_stack: Some(kiapi::board::types::PadStack {
                drill: Some(kiapi::board::types::DrillProperties {
                    diameter: Some(vec2(0.3, 0.3)),
                    ..Default::default()
                }),
                copper_layers: vec![kiapi::board::types::PadStackLayer {
                    size: Some(vec2(0.6, 0.6)),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn call(handler: &McpHandler, name: &str, args: Value) -> (bool, Value) {
    let response = handler.handle_message(json!({"jsonrpc":"2.0","id":72,"method":"tools/call","params":{"name":name,"arguments":args}})).await.unwrap();
    assert!(response.error.is_none(), "{response:?}");
    let result = response.result.unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        result["isError"] == true,
        serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    )
}

async fn bridge(
    root: &Path,
    board: &Path,
    dsn: &'static str,
    exports: Arc<AtomicUsize>,
) -> tokio::task::JoinHandle<()> {
    use axum::{
        Json,
        routing::{get, post},
    };
    let token = "native-profile-test-token-000000000000";
    let pid = std::process::id();
    let status = move |headers: axum::http::HeaderMap| async move {
        assert_eq!(headers["authorization"], format!("Bearer {token}"));
        Json(json!({"success":true,"protocol_version":1,"pid":pid,"native_specctra_export":true}))
    };
    let path = root.join("native.dsn");
    let board = board.to_path_buf();
    let export = move |headers: axum::http::HeaderMap, Json(args): Json<Value>| {
        let path = path.clone();
        let board = board.clone();
        let exports = exports.clone();
        async move {
            assert_eq!(headers["authorization"], format!("Bearer {token}"));
            assert_eq!(args["expected_board"], board.to_string_lossy().as_ref());
            exports.fetch_add(1, Ordering::SeqCst);
            std::fs::write(&path, dsn).unwrap();
            Json(
                json!({"success":true,"protocol_version":1,"pid":pid,"board_path":board,"dsn_path":path,"dsn_bytes":dsn.len()}),
            )
        }
    };
    let app = axum::Router::new()
        .route("/v1/status", get(status))
        .route("/v1/export-specctra-dsn", post(export));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(root.join("bridge-test.json"),json!({"protocol_version":1,"pid":pid,"address":format!("http://{}",listener.local_addr().unwrap()),"token":token,"started_at_unix":1.0}).to_string()).unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    })
}

async fn scenario(
    root: &Path,
    label: &str,
    source: &str,
    dsn: Option<&'static str>,
    mode: &str,
    custom_rules: Option<&str>,
    unstable: bool,
) -> (bool, Value, usize, bool, bool) {
    let change = if unstable {
        Snapshot::ChangedAfterBridge
    } else {
        Snapshot::Stable
    };
    let (result, captured) =
        serve_export(root, label, source, dsn, mode, custom_rules, change).await;
    assert_eq!(captured, 0, "{label}: {result:?}");
    result
}

enum Snapshot {
    Stable,
    ChangedDuringRules,
    ChangedAfterBridge,
    BusyAfterBridge,
    Invalid,
    MissingLayers,
    MissingNet,
    MissingWidth,
    /// Every net's class has a 0.8 / 0.4 mm via.
    WideVias,
    /// Every net's class has a 0.8004 / 0.4002 mm via (#1935).
    FractionalVias,
}

async fn serve_export(
    root: &Path,
    label: &str,
    source: &str,
    dsn: Option<&'static str>,
    mode: &str,
    custom_rules: Option<&str>,
    snapshot: Snapshot,
) -> ((bool, Value, usize, bool, bool), usize) {
    serve_export_with(
        root,
        label,
        source,
        dsn,
        mode,
        custom_rules,
        snapshot,
        json!({}),
    )
    .await
}

/// `serve_export`, with `extra` arguments added to the export's.
#[allow(clippy::too_many_arguments)]
async fn serve_export_with(
    root: &Path,
    label: &str,
    source: &str,
    dsn: Option<&'static str>,
    mode: &str,
    custom_rules: Option<&str>,
    snapshot: Snapshot,
    extra: Value,
) -> ((bool, Value, usize, bool, bool), usize) {
    let registration = root.join("bridge-test.json");
    if registration.exists() {
        std::fs::remove_file(registration).unwrap();
    }
    let case = root.join(label);
    std::fs::create_dir_all(&case).unwrap();
    let board = case.join("board.kicad_pcb");
    std::fs::write(&board, source).unwrap();
    if let Some(rules) = custom_rules {
        std::fs::write(board.with_extension("kicad_dru"), rules).unwrap();
    }
    let output = case.join("board.dsn");
    let calls = Arc::new(AtomicUsize::new(0));
    let bridge_task = match dsn {
        Some(dsn) => Some(bridge(root, &board, dsn, calls.clone()).await),
        None => None,
    };
    let observed = calls.clone();
    let busy = matches!(snapshot, Snapshot::BusyAfterBridge);
    let ipc_source = source.to_string();
    let nets: &[&str] = if matches!(snapshot, Snapshot::MissingNet) {
        &["GND"]
    } else {
        &["GND", "VCC"]
    };
    let reads = AtomicUsize::new(0);
    let ipc = spawn_kicad_holding_board_with_reply_override(
        &board,
        vec![],
        move |command| {
            if busy && observed.load(Ordering::SeqCst) != 0 {
                return Some(refusal(
                    kiapi::common::ApiStatusCode::AsBusy,
                    "busy after bridge",
                ));
            }
            // KiCad 10 has no export job.
            command
                .type_url
                .ends_with("RunBoardJobExportSpecctraDsn")
                .then(|| refusal(kiapi::common::ApiStatusCode::AsUnhandled, "no handler"))
        },
        move |command| {
            Some(match command.type_url.rsplit('.').next().unwrap() {
                "SaveDocumentToString" => pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: match (&snapshot, reads.fetch_add(1, Ordering::SeqCst)) {
                            (Snapshot::Invalid, _) => "(".into(),
                            (Snapshot::MissingLayers, _) => "(kicad_pcb)".into(),
                            (Snapshot::ChangedDuringRules, 1)
                            | (Snapshot::ChangedAfterBridge, 2) => format!("{ipc_source}\n"),
                            _ => ipc_source.clone(),
                        },
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ),
                "GetNets" => pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: (1..)
                            .zip(nets)
                            .map(|(code, name)| net(name, code))
                            .collect(),
                    },
                    "kiapi.board.commands.NetsResponse",
                ),
                "GetNetClassForNets" => pack_any(
                    &kiapi::board::commands::NetClassForNetsResponse {
                        classes: nets
                            .iter()
                            .copied()
                            .map(|n| {
                                let mut class = default_class();
                                if matches!(snapshot, Snapshot::MissingWidth) && n == "VCC" {
                                    class.board.as_mut().unwrap().track_width = None;
                                }
                                let via_mm = match snapshot {
                                    Snapshot::WideVias => Some((0.8, 0.4)),
                                    Snapshot::FractionalVias => Some((0.8004, 0.4002)),
                                    _ => None,
                                };
                                if let Some((size, drill)) = via_mm {
                                    let settings = class.board.as_mut().unwrap();
                                    let via = settings.via_stack.as_mut().unwrap();
                                    via.drill.as_mut().unwrap().diameter = Some(vec2(drill, drill));
                                    via.copper_layers[0].size = Some(vec2(size, size));
                                }
                                (n.into(), class)
                            })
                            .collect(),
                    },
                    "kiapi.board.commands.NetClassForNetsResponse",
                ),
                _ => return None,
            })
        },
    );
    let handler = crate::test_handler(ServerConfig {
        ipc_address: ipc.address().into(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
    let mut args = json!({"board":board,"output":output,"native_bridge_mode":mode});
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    let (error, body) = call(&handler, "export_specctra_dsn", args).await;
    let manifest = output.with_extension("dsn.copperpour.json");
    if !error {
        assert_eq!(
            body["source_sha256"],
            crate::hex::sha256_hex(source.as_bytes())
        );
        let written = std::fs::read_to_string(&output).unwrap();
        if mode != "disable" && body["method"] == "kicad10_native_actionplugin" {
            assert_eq!(written, dsn.unwrap());
            let plan = crate::specctra_ses::parse_import_plan(
                &board,
                source,
                &std::fs::read_to_string(&manifest).unwrap(),
                SES,
            );
            if source == CIRCLE {
                assert_eq!(plan.unwrap().tracks.len(), 5);
            }
        }
    }
    assert_eq!(std::fs::read_to_string(board).unwrap(), source);
    if let Some(task) = bridge_task {
        task.abort();
        let _ = task.await;
    }
    let result = (
        error,
        body,
        calls.load(Ordering::SeqCst),
        output.exists(),
        manifest.exists(),
    );
    (result, reporter.captured().len())
}

fn refusal(status: kiapi::common::ApiStatusCode, message: &str) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message: message.into(),
        }),
        ..Default::default()
    }
}

/// What the KiCad 11 of [`export_from_kicad_11`] does with the export job.
#[derive(Clone, Copy, PartialEq)]
enum Job {
    Writes(&'static str),
    WritesAndTheBoardChanges(&'static str),
    Fails,
    WritesNothing,
    HasNoEditor,
    IsBusy,
    AnswersWithoutStatus,
    AnswersWithoutResult,
}

/// `export_specctra_dsn` against a KiCad 11 holding the circle board: whether it
/// refused, its body, the DSN it published, and the files left beside the board.
async fn export_from_kicad_11(job: Job, mode: &str) -> (bool, Value, Option<String>, Vec<String>) {
    use kiapi::common::types::{JobStatus, RunJobResponse};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let board = root.join("board.kicad_pcb");
    std::fs::write(&board, CIRCLE).unwrap();
    let ran = AtomicUsize::new(0);
    let ipc = spawn_kicad_holding_board_with_reply_override(
        &board,
        vec![],
        move |command| match (command.type_url.rsplit('.').next().unwrap(), job) {
            ("GetBoardEditorAppearanceSettings", Job::HasNoEditor) => Some(refusal(
                kiapi::common::ApiStatusCode::AsUnimplemented,
                "GetBoardEditorAppearanceSettings is not available in headless mode",
            )),
            ("RunBoardJobExportSpecctraDsn", Job::IsBusy) => Some(refusal(
                kiapi::common::ApiStatusCode::AsBusy,
                "KiCad is busy",
            )),
            ("RunBoardJobExportSpecctraDsn", Job::AnswersWithoutStatus) => {
                Some(kiapi::common::ApiResponse::default())
            }
            ("RunBoardJobExportSpecctraDsn", Job::AnswersWithoutResult) => {
                Some(refusal(kiapi::common::ApiStatusCode::AsOk, ""))
            }
            _ => None,
        },
        move |command| {
            Some(match command.type_url.rsplit('.').next().unwrap() {
                "SaveDocumentToString" => {
                    let changed = matches!(job, Job::WritesAndTheBoardChanges(_))
                        && ran.load(Ordering::SeqCst) != 0;
                    pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            contents: format!("{CIRCLE}{}", if changed { "\n" } else { "" }),
                            document: None,
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    )
                }
                "GetNets" => pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: vec![net("GND", 1), net("VCC", 2)],
                    },
                    "kiapi.board.commands.NetsResponse",
                ),
                "GetNetClassForNets" => pack_any(
                    &kiapi::board::commands::NetClassForNetsResponse {
                        classes: ["GND", "VCC"]
                            .map(|name| (name.to_string(), default_class()))
                            .into(),
                    },
                    "kiapi.board.commands.NetClassForNetsResponse",
                ),
                "RunBoardJobExportSpecctraDsn" => {
                    ran.fetch_add(1, Ordering::SeqCst);
                    let request = kiapi::board::jobs::RunBoardJobExportSpecctraDsn::decode(
                        command.value.as_slice(),
                    )
                    .unwrap();
                    let settings = request.job_settings.unwrap();
                    assert!(settings.document.is_some());
                    let (status, message) = match job {
                        Job::Writes(dsn) | Job::WritesAndTheBoardChanges(dsn) => {
                            // KiCad names the DSN after the file it writes.
                            let name = format!("(pcb \"{}\"", settings.output_path);
                            let dsn = dsn.replacen("(pcb board.dsn", &name, 1);
                            std::fs::write(&settings.output_path, dsn).unwrap();
                            (JobStatus::JsSuccess, String::new())
                        }
                        Job::Fails => (JobStatus::JsError, "exit code 4: no such folder\n".into()),
                        Job::WritesNothing => (JobStatus::JsSuccess, String::new()),
                        _ => panic!("the reply override answers the job"),
                    };
                    pack_any(
                        &RunJobResponse {
                            status: status as i32,
                            output_path: vec![settings.output_path],
                            message,
                        },
                        "kiapi.common.types.RunJobResponse",
                    )
                }
                _ => return None,
            })
        },
    );
    let handler = crate::test_handler(ServerConfig {
        ipc_address: ipc.address().into(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let output = root.join("routed.dsn");
    let args = json!({"board": board, "output": output, "native_bridge_mode": mode});
    let (error, body) = call(&handler, "export_specctra_dsn", args).await;
    let name = output.to_string_lossy().into_owned();
    let dsn = std::fs::read_to_string(&output)
        .ok()
        .map(|dsn| dsn.replacen(&format!("(pcb \"{name}\""), "(pcb board.dsn", 1));
    let mut files = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    files.sort();
    (error, body, dsn, files)
}

/// KiCad 11 exports the open board itself (#1243). Its DSN is published as KiCad wrote
/// it, named after the requested file, and nothing else stays beside the board.
#[tokio::test]
async fn kicad_11_exports_the_native_dsn_over_ipc() {
    for mode in ["require", "prefer"] {
        let (error, body, dsn, files) =
            export_from_kicad_11(Job::Writes(CIRCLE_DSN_11), mode).await;
        assert!(!error, "{body}");
        assert_eq!(body["method"], "kicad11_native_ipc");
        assert_eq!(body["native_bridge_pid"], Value::Null);
        assert_eq!(body["native_bridge_diagnostics"], json!([]));
        assert_eq!(dsn.unwrap(), CIRCLE_DSN_11);
        assert_eq!(
            files,
            [
                "board.kicad_pcb",
                "routed.dsn",
                "routed.dsn.copperpour.json"
            ]
        );
    }
    let (error, body, ..) = export_from_kicad_11(Job::Fails, "disable").await;
    assert!(!error, "{body}");
    assert_eq!(body["method"], "kicad_ipc_snapshot");
}

/// Without a DSN from KiCad 11 that fits the board, `require` says why and publishes
/// nothing, and `prefer` uses the Rust writer.
#[tokio::test]
async fn a_failed_kicad_11_export_is_refused_or_falls_back() {
    let moved: &'static str = Box::leak(
        CIRCLE_DSN_11
            .replace("(place R1 100000 -50000", "(place R1 101000 -50000")
            .into_boxed_str(),
    );
    assert_ne!(moved, CIRCLE_DSN_11);
    for (job, reason) in [
        (
            Job::Fails,
            "KiCad's Specctra export job ended with JS_ERROR: exit code 4: no such folder",
        ),
        (
            Job::WritesNothing,
            "read the DSN KiCad exported: No such file or directory (os error 2)",
        ),
        (
            Job::HasNoEditor,
            "this KiCad runs without the PCB Editor, and then exports a saved board file \
             instead of the open board",
        ),
        (
            Job::Writes(moved),
            "native DSN changed placement or pins for component 'R1'",
        ),
    ] {
        let (error, body, _, files) = export_from_kicad_11(job, "require").await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(!message.contains("KiCad 10"), "{message}");
        assert_eq!(files, ["board.kicad_pcb"]);

        let (error, body, dsn, _) = export_from_kicad_11(job, "prefer").await;
        assert!(!error, "{body}");
        assert_eq!(body["method"], "kicad_ipc_snapshot");
        let diagnostics = body["native_bridge_diagnostics"].to_string();
        assert!(diagnostics.contains(reason), "{diagnostics}");
        assert!(dsn.is_some());
    }
}

/// A reply KiCad 11 did not give, or gave while busy, is no fault of the board: `require`
/// reports the IPC failure as such, and `prefer` uses the Rust writer.
#[tokio::test]
async fn a_lost_or_busy_kicad_11_reply_is_reported_as_an_ipc_failure() {
    let unread = "Could not read the live board for Specctra export: KiCad IPC outcome \
                  unknown for kiapi.board.jobs.RunBoardJobExportSpecctraDsn: ";
    for (job, kind, reason) in [
        (
            Job::AnswersWithoutStatus,
            "handler_error",
            "KiCad IPC response is missing its status",
        ),
        (
            Job::AnswersWithoutResult,
            "handler_error",
            "KiCad returned no RunBoardJobExportSpecctraDsn response payload",
        ),
        (Job::IsBusy, "plan_blocked", "KiCad is busy"),
    ] {
        let (error, body, _, files) = export_from_kicad_11(job, "require").await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(reason), "{message}");
        assert!(!message.contains("required but failed"), "{message}");
        assert!(!message.contains("Do not retry"), "{message}");
        if job == Job::IsBusy {
            assert!(message.contains("AS_BUSY"), "{message}");
            assert!(!body["recovery"].is_null(), "{body}");
        } else {
            assert!(message.starts_with(unread), "{message}");
        }
        assert_eq!(files, ["board.kicad_pcb"]);

        let (error, body, dsn, _) = export_from_kicad_11(job, "prefer").await;
        assert!(!error, "{body}");
        assert_eq!(body["method"], "kicad_ipc_snapshot");
        let diagnostics = body["native_bridge_diagnostics"].to_string();
        assert!(diagnostics.contains(reason), "{diagnostics}");
        assert!(!diagnostics.contains("Do not retry"), "{diagnostics}");
        assert!(dsn.is_some());
    }
}

/// A board edited while KiCad 11 exported is a conflict in both modes.
#[tokio::test]
async fn a_board_changed_during_the_kicad_11_export_is_a_conflict() {
    for mode in ["require", "prefer"] {
        let job = Job::WritesAndTheBoardChanges(CIRCLE_DSN_11);
        let (error, body, _, files) = export_from_kicad_11(job, mode).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains("changed during native Specctra export"),
            "{body}"
        );
        assert_eq!(files, ["board.kicad_pcb"]);
    }
}

fn run_isolated_native_profile(test_name: &str, group: &str) {
    const CHILD: &str = "COPPERPOUR_NATIVE_PROFILE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let temp = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("tools::pcb_export::native_specctra_order_tests::{test_name}"),
                "--nocapture",
            ])
            .env(CHILD, group)
            .env("COPPERPOUR_BRIDGE_DIR", temp.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("running 1 test"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    assert_eq!(std::env::var(CHILD).unwrap(), group);
    let root = PathBuf::from(std::env::var_os("COPPERPOUR_BRIDGE_DIR").unwrap())
        .canonicalize()
        .unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        match group {
            "native-first" => {
                for mode in ["require", "prefer"] {
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &format!("circle-{mode}"),
                        CIRCLE,
                        Some(CIRCLE_DSN),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert!(!error, "{body}");
                    assert_eq!(body["method"], "kicad10_native_actionplugin");
                    assert_eq!(count, 1);
                    assert!(dsn && manifest);
                }
            }
            "rust-only" => {
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "circle-disabled",
                    open_outline(),
                    Some(CIRCLE_DSN),
                    "disable",
                    None,
                    false,
                )
                .await;
                assert!(error && body.to_string().contains("degree"), "{body}");
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert!(body["message"].as_str().unwrap().contains("Check the board and footprint Edge.Cuts"));
                assert!(!body["error"]["reasons"][0].as_str().unwrap().contains("native bridge:"), "{body}");
                assert_eq!(count, 0);
                assert!(!dsn && !manifest);
            }
            "required-unavailable" => {
                let (error, body, _, dsn, manifest) = scenario(
                    &root,
                    "circle-required-unavailable",
                    open_outline(),
                    None,
                    "require",
                    None,
                    false,
                )
                .await;
                let reason = "no enabled KiCad 10 native bridge registration was found";
                assert!(error, "{body}");
                assert_eq!(
                    body["message"],
                    format!("KiCad 10 native Specctra bridge was required but unavailable: {reason}"),
                    "{body}"
                );
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert_eq!(body["error"]["operation"], "export_specctra_dsn", "{body}");
                assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
                assert!(!body.to_string().contains("degree"));
                assert!(!dsn && !manifest);
            }
            "fallback" => {
                let (error, body, _, dsn, manifest) = scenario(
                    &root,
                    "circle-preferred-unavailable",
                    open_outline(),
                    None,
                    "prefer",
                    None,
                    false,
                )
                .await;
                assert!(
                    error
                        && body.to_string().contains("Rust fallback refused")
                        && body.to_string().contains("degree"),
                    "{body}"
                );
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert!(body["error"]["reasons"][0].as_str().unwrap().contains("no enabled KiCad 10 native bridge"));
                assert!(!dsn && !manifest);
                let (error, body, _, dsn, manifest) = scenario(
                    &root,
                    "rect-preferred-unavailable",
                    RECT,
                    None,
                    "prefer",
                    None,
                    false,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad_ipc_snapshot");
                assert!(dsn && manifest);
            }
            "validation" => {
                let invalid: &'static str = Box::leak(
                    RECT_DSN
                        .replace("(place R1 100000 -50000", "(place R1 101000 -50000")
                        .into_boxed_str(),
                );
                assert_ne!(invalid, RECT_DSN);
                for mode in ["prefer", "require"] {
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &format!("invalid-native-{mode}"),
                        RECT,
                        Some(invalid),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert_eq!(count, 1);
                    if mode == "require" {
                        let reason = "native DSN changed placement or pins for component 'R1'";
                        assert!(error, "{body}");
                        assert_eq!(
                            body["message"],
                            format!("KiCad native Specctra export was required but its semantic validation failed: {reason}"),
                            "{body}"
                        );
                        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                        assert_eq!(body["error"]["operation"], "export_specctra_dsn", "{body}");
                        assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
                        assert!(!dsn && !manifest);
                    } else {
                        assert!(!error, "{body}");
                        assert_eq!(body["method"], "kicad_ipc_snapshot");
                        assert!(!body["native_bridge_diagnostics"]
                            .as_array()
                            .unwrap()
                            .is_empty());
                        assert!(dsn && manifest);
                    }
                }
            }
            "rule-area-grid" => {
                let source = include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.kicad_pcb")
                    .replacen("(xy 113 44)", "(xy 113.0006 44)", 1);
                assert!(source.contains("(xy 113.0006 44)"));
                for mode in ["disable", "prefer", "require"] {
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &format!("off-grid-{mode}"),
                        &source,
                        Some(include_str!(
                            "../../../copperpour-core/tests/fixtures/specctra_rule_areas.native-kicad-10.dsn"
                        )),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert!(
                        error && body.to_string().contains("whole-micrometre grid"),
                        "{body}"
                    );
                    assert_eq!(count, 0, "bridge must not export an unsupported snapshot");
                    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                    assert!(!dsn && !manifest);
                    assert_eq!(
                        std::fs::read_to_string(
                            root.join(format!("off-grid-{mode}/board.kicad_pcb"))
                        )
                        .unwrap(),
                        source
                    );
                }
            }
            "shared" => {
                // The same board exports in every mode without the rules
                // file, so only the custom-rules check refuses it.
                const NOT_CARRIED: &str = "custom DRC rules are not carried to the router, \
                     so Copperpour cannot vouch for routes against them";
                for mode in ["disable", "prefer", "require"] {
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &format!("plain-{mode}"),
                        RECT,
                        Some(RECT_DSN),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert!(!error && dsn && manifest, "{body}");
                    let (method, exports) = if mode == "disable" {
                        ("kicad_ipc_snapshot", 0)
                    } else {
                        ("kicad10_native_actionplugin", 1)
                    };
                    assert_eq!(body["method"], method, "{body}");
                    assert_eq!(count, exports);
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &format!("custom-{mode}"),
                        RECT,
                        Some(RECT_DSN),
                        mode,
                        Some(UNPARSEABLE_RULES),
                        false,
                    )
                    .await;
                    assert!(error, "{body}");
                    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                    assert!(body["message"]
                        .as_str()
                        .unwrap()
                        .contains("Fix any parse errors first"));
                    for text in [&body["message"], &body["error"]["reasons"][0]] {
                        let text = text.as_str().unwrap();
                        assert!(text.contains(NOT_CARRIED), "{body}");
                        assert!(text.contains("the rules file does not parse"), "{body}");
                        assert!(!text.contains("routing profile"), "{body}");
                    }
                    assert_eq!(count, 0);
                    assert!(!dsn && !manifest);
                }
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "unlocked-routing",
                    APPLIED,
                    Some(CIRCLE_DSN),
                    "require",
                    None,
                    false,
                )
                .await;
                assert!(error && body.to_string().contains("not locked"), "{body}");
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert_eq!(count, 0);
                assert!(!dsn && !manifest);
            }
            "net-selection" => {
                // The Rust export leaves GND out of routing (#1654): its DSN
                // puts GND in an unrouted class, and the response and the
                // manifest name it. Routing only VCC writes the same files.
                let mut written = Vec::new();
                for (label, selection) in [
                    ("not-gnd", json!({ "nets_not_to_route": ["GND"] })),
                    ("only-vcc", json!({ "nets_to_route": ["VCC"] })),
                ] {
                    let ((error, body, count, dsn, manifest), captured) = serve_export_with(
                        &root, label, RECT, Some(RECT_DSN), "disable", None, Snapshot::Stable,
                        selection,
                    )
                    .await;
                    assert_eq!(captured, 0, "{body}");
                    assert!(!error && dsn && manifest, "{body}");
                    assert_eq!(count, 0, "{body}");
                    assert_eq!(body["unrouted_nets"], json!(["GND"]), "{body}");
                    let case = root.join(label);
                    let dsn = std::fs::read_to_string(case.join("board.dsn")).unwrap();
                    assert!(dsn.contains("(class copperpour_unrouted_0001 GND"), "{dsn}");
                    let manifest: Value = serde_json::from_str(
                        &std::fs::read_to_string(case.join("board.dsn.copperpour.json")).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(manifest["schema_version"], crate::specctra::MANIFEST_SCHEMA_VERSION);
                    assert_eq!(manifest["unrouted_nets"], json!(["GND"]));
                    // Each case has its own folder, which only `board_path` names.
                    let mut manifest = manifest;
                    manifest.as_object_mut().unwrap().remove("board_path");
                    written.push((dsn, manifest));
                }
                assert_eq!(written[0], written[1]);
                // Without a selection nothing is left out.
                let (error, body, _, _, _) =
                    scenario(&root, "every-net", RECT, Some(RECT_DSN), "disable", None, false).await;
                assert!(!error, "{body}");
                assert_eq!(body["unrouted_nets"], json!([]), "{body}");

                // Each refusal names its argument and writes nothing; a native
                // mode is refused before the bridge is asked.
                for (label, mode, selection, field, reason) in [
                    ("unknown", "disable", json!({ "nets_not_to_route": ["GDN"] }),
                     "nets_not_to_route", "no pad on the board is on net(s) 'GDN'"),
                    ("everything", "disable", json!({ "nets_not_to_route": ["GND", "VCC"] }),
                     "nets_not_to_route", "leaves no net to route"),
                    ("both", "disable",
                     json!({ "nets_to_route": ["VCC"], "nets_not_to_route": ["GND"] }),
                     "nets_not_to_route", "not both"),
                    ("repeated", "disable", json!({ "nets_to_route": ["VCC", "VCC"] }),
                     "nets_to_route", "repeats net 'VCC'"),
                    ("empty-name", "disable", json!({ "nets_to_route": [""] }),
                     "nets_to_route[0]", "shorter than 1 character"),
                    ("native", "prefer", json!({ "nets_to_route": ["VCC"] }),
                     "native_bridge_mode", "only the Rust writer"),
                    ("native-required", "require", json!({ "nets_not_to_route": ["GND"] }),
                     "native_bridge_mode", "only the Rust writer"),
                ] {
                    let ((error, body, count, dsn, manifest), captured) = serve_export_with(
                        &root, label, RECT, Some(RECT_DSN), mode, None, Snapshot::Stable,
                        selection,
                    )
                    .await;
                    assert_eq!(captured, 0, "{label}: {body}");
                    assert!(error, "{label}: {body}");
                    assert_eq!(body["error"]["kind"], "invalid_argument", "{label}: {body}");
                    assert_eq!(body["error"]["field"], field, "{label}: {body}");
                    assert!(body["message"].as_str().unwrap().contains(reason), "{label}: {body}");
                    assert_eq!(count, 0, "{label}: {body}");
                    assert!(!dsn && !manifest, "{label}: {body}");
                }
            }
            "pad-only-rules" => {
                // Native and Rust exports alike accept the pad-only rules,
                // list them, and bind the manifest to the file's hash; the
                // native sessions then plan (`scenario` checks CIRCLE's).
                for (mode, source, dsn) in [
                    ("disable", RECT, RECT_DSN),
                    ("prefer", CIRCLE, CIRCLE_DSN),
                    ("require", CIRCLE, CIRCLE_DSN),
                ] {
                    let label = format!("pad-only-{mode}");
                    let (error, body, _, dsn, manifest) = scenario(
                        &root,
                        &label,
                        source,
                        Some(dsn),
                        mode,
                        Some(PAD_ONLY_RULES),
                        false,
                    )
                    .await;
                    assert!(!error && dsn && manifest, "{body}");
                    let names = json!(["jlc_pth_annular", "jlc_npth_min", "jlc_silk_to_pad"]);
                    assert_eq!(body["custom_rules_not_carried"], names, "{body}");
                    let written: Value = serde_json::from_str(
                        &std::fs::read_to_string(
                            root.join(&label).join("board.dsn.copperpour.json"),
                        )
                        .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        written["schema_version"],
                        crate::specctra::MANIFEST_SCHEMA_VERSION
                    );
                    assert_eq!(
                        written["router_invariant_rules"],
                        json!({
                            "rules_sha256": crate::hex::sha256_hex(PAD_ONLY_RULES.as_bytes()),
                            "rules": names,
                        })
                    );
                }
                // Without a rules file the list is empty and nothing is recorded.
                let (error, body, _, _, _) = scenario(
                    &root,
                    "no-rules",
                    RECT,
                    Some(RECT_DSN),
                    "disable",
                    None,
                    false,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["custom_rules_not_carried"], json!([]), "{body}");
                let written: Value = serde_json::from_str(
                    &std::fs::read_to_string(root.join("no-rules/board.dsn.copperpour.json"))
                        .unwrap(),
                )
                .unwrap();
                assert!(written.get("router_invariant_rules").is_none(), "{written}");
            }
            "router-rules" => {
                // Native and Rust exports alike accept rules a route can
                // break, list them for the router, and bind the manifest to
                // the file's hash under their own key.
                for (mode, source, dsn) in [
                    ("disable", RECT, RECT_DSN),
                    ("prefer", CIRCLE, CIRCLE_DSN),
                    ("require", CIRCLE, CIRCLE_DSN),
                ] {
                    let label = format!("router-rules-{mode}");
                    let (error, body, _, dsn, manifest) = scenario(
                        &root,
                        &label,
                        source,
                        Some(dsn),
                        mode,
                        Some(BREAKABLE_RULES),
                        false,
                    )
                    .await;
                    assert!(!error && dsn && manifest, "{body}");
                    assert_eq!(body["custom_rules_for_router"], json!(["wide"]), "{body}");
                    assert_eq!(body["custom_rules_not_carried"], json!([]), "{body}");
                    let written: Value = serde_json::from_str(
                        &std::fs::read_to_string(
                            root.join(&label).join("board.dsn.copperpour.json"),
                        )
                        .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        written["custom_rules_for_router"],
                        json!({
                            "rules_sha256": crate::hex::sha256_hex(BREAKABLE_RULES.as_bytes()),
                            "rules": ["wide"],
                        })
                    );
                    assert!(written.get("router_invariant_rules").is_none(), "{written}");
                }
                // A layer clause may name a layer by the board's own name for
                // it: the fixture names F.SilkS F.Silkscreen, as KiCad 10 does.
                let (error, body, _, dsn, manifest) = scenario(
                    &root,
                    "router-rules-board-layer-name",
                    RECT,
                    Some(RECT_DSN),
                    "disable",
                    Some(BOARD_LAYER_NAME_RULES),
                    false,
                )
                .await;
                assert!(!error && dsn && manifest, "{body}");
                assert_eq!(body["custom_rules_for_router"], json!(["silk"]), "{body}");
            }
            "outline-classes" => {
                // All are expected refusals. Only the two-loop board can use native export.
                let close = CIRCLE.rfind(')').unwrap();
                let with = |shape: &str| -> &'static str {
                    Box::leak(
                        format!("{}{shape}\n{}", &CIRCLE[..close], &CIRCLE[close..])
                            .into_boxed_str(),
                    )
                };
                let edge = "(stroke (width 0.05) (type default)) (layer \"Edge.Cuts\")";
                let two = with(&format!("(gr_rect (start 200 100) (end 210 110) {edge})"));
                let stray = with(&format!("(gr_line (start 150 90) (end 150.004 90) {edge})"));
                let degenerate =
                    with(&format!("(gr_rect (start 200 100) (end 200 110) {edge})"));
                let bowtie = include_str!(
                    "../../../copperpour-core/tests/fixtures/specctra_outline_bowtie.kicad_pcb"
                );
                for (label, board, text, fix_outline) in [
                    ("outline-two-loops", two, "more than one loop", false),
                    ("outline-stray-line", stray, "bounding box", true),
                    ("outline-bowtie", bowtie, "intersects itself", true),
                    ("outline-degenerate", degenerate, "has no area", true),
                ] {
                    let (error, body, count, dsn, manifest) =
                        scenario(&root, label, board, Some(CIRCLE_DSN), "disable", None, false)
                            .await;
                    assert!(error, "{body}");
                    assert_eq!(body["error"]["kind"], "plan_blocked", "{label}: {body}");
                    assert_eq!(
                        body["error"]["operation"], "export_specctra_dsn",
                        "{label}: {body}"
                    );
                    let reasons = body["error"]["reasons"].as_array().unwrap();
                    assert!(
                        reasons.iter().any(|r| r.as_str().unwrap_or("").contains(text)),
                        "{label}: {body}"
                    );
                    assert!(body["message"].as_str().unwrap().contains(text), "{body}");
                    assert_eq!(body["message"].as_str().unwrap().contains("Check the board and footprint Edge.Cuts"), fix_outline, "{body}");
                    assert_eq!(count, 0);
                    assert!(!dsn && !manifest);
                }
            }
            "project" => {
                let rounded = include_str!("../../../copperpour-core/tests/fixtures/specctra_rounded_outline.kicad_pcb");
                for (label, source, kind, diagnostic) in [
                    ("bad-arc-project", rounded, "malformed_file", "parse project"),
                    ("bad-hole-project", SLOTTED_HOLES, "malformed_file", "parse project"),
                    ("unreadable-project", rounded, "handler_error", "read project"),
                    ("grid", rounded, "plan_blocked", "max_error is smaller than the DSN coordinate resolution"),
                ] {
                    let case = root.join(label);
                    std::fs::create_dir(&case).unwrap();
                    let project = case.join("board.kicad_pro");
                    if label == "unreadable-project" {
                        std::fs::create_dir(&project).unwrap();
                    } else if label == "grid" {
                        let mut settings: Value = serde_json::from_str(include_str!(
                            "../../../copperpour-core/tests/fixtures/specctra_rounded_outline.kicad_pro"
                        )).unwrap();
                        settings["board"]["design_settings"]["rules"]["max_error"] = json!(0.0005);
                        std::fs::write(&project, settings.to_string()).unwrap();
                    } else {
                        std::fs::File::create(&project).unwrap();
                    }
                    let mode = if label == "bad-hole-project" { "disable" } else { "prefer" };
                    let ((error, body, count, dsn, manifest), captured) =
                        serve_export(&root, label, source, None, mode, None, Snapshot::Stable).await;
                    assert_eq!(captured, usize::from(kind == "handler_error"), "{body}");
                    assert!(error && body["message"].as_str().unwrap().contains(diagnostic), "{body}");
                    assert_eq!(body["message"].as_str().unwrap().contains("native bridge:"), mode == "prefer", "{body}");
                    assert_eq!(body["error"]["kind"], kind, "{body}");
                    if kind == "malformed_file" {
                        assert_eq!(body["error"]["path"], project.to_str().unwrap());
                        assert_eq!(body["error"]["reason"].as_str().unwrap().contains("native bridge:"), mode == "prefer", "{body}");
                    }
                    assert_eq!(count, 0);
                    assert!(!dsn && !manifest);
                }
            }
            "revision" => {
                for (label, snapshot, kind, diagnostic, exports) in [
                    ("malformed", Snapshot::Invalid, "handler_error", "parse KiCad IPC board snapshot", 0),
                    ("missing-layers", Snapshot::MissingLayers, "handler_error", "board has no layers table", 0),
                    ("missing-net", Snapshot::MissingNet, "handler_error", "no effective routing rules for net 'VCC'", 0),
                    ("missing-width", Snapshot::MissingWidth, "plan_blocked", "net 'VCC', effective net class 'Default': missing track width", 0),
                    ("during-rules", Snapshot::ChangedDuringRules, "conflict", "routing rules were captured", 0),
                    ("busy-after-bridge", Snapshot::BusyAfterBridge, "plan_blocked", "busy", 1),
                ] {
                    let ((error, body, count, dsn, manifest), captured) = serve_export(
                        &root, label, CIRCLE, Some(CIRCLE_DSN), "prefer", None, snapshot,
                    ).await;
                    assert_eq!(captured, usize::from(kind == "handler_error"), "{body}");
                    assert!(error && body["message"].as_str().unwrap().contains(diagnostic), "{body}");
                    assert_eq!(body["error"]["kind"], kind, "{body}");
                    assert_eq!(count, exports);
                    assert!(!dsn && !manifest);
                }
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "changed-revision",
                    CIRCLE,
                    Some(CIRCLE_DSN),
                    "require",
                    None,
                    true,
                )
                .await;
                assert!(error, "{body}");
                assert_eq!(body["error"]["kind"], "conflict");
                assert_eq!(count, 1);
                assert!(!dsn && !manifest);
            }
            "repeated-pads" => {
                for mode in ["require", "prefer"] {
                    let label = format!("duplicate-mp-{mode}");
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &label,
                        DUPLICATE_MP,
                        Some(DUPLICATE_MP_DSN),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert!(!error, "{body}");
                    assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                    assert_eq!(count, 1);
                    assert!(dsn && manifest);
                    let case = root.join(&label);
                    let manifest =
                        std::fs::read_to_string(case.join("board.dsn.copperpour.json")).unwrap();
                    let written: Value = serde_json::from_str(&manifest).unwrap();
                    assert_eq!(written["dsn_pin_names"], "kicad", "{written}");
                    // KiCad's `MP` is the pad at +1.8 mm, the second by UUID.
                    let mp = written["components"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|component| component["reference"] == "J1")
                        .unwrap()["pads"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|pin| pin["pad_number"] == "MP")
                        .map(|pin| (pin["dsn_pin"].clone(), pin["pad_uuid"].clone()))
                        .collect::<Vec<_>>();
                    assert_eq!(
                        mp,
                        [
                            (json!("J1-MP@1"), json!("550c489f-8422-4919-91a6-15d69b43a49a")),
                            (json!("J1-MP"), json!("ce9e8222-11b6-4e53-9716-46236e235ef7")),
                        ]
                    );
                    let plan = crate::specctra_ses::parse_import_plan(
                        &case.join("board.kicad_pcb"),
                        DUPLICATE_MP,
                        &manifest,
                        DUPLICATE_MP_SES,
                    )
                    .unwrap();
                    assert_eq!(plan.tracks.len(), 12);
                }
                // Two pads of one number at one position: `require` refuses,
                // `prefer` falls back to Copperpour's export.
                let reason = "KiCad native DSN adoption cannot tell J1's pads 'MP' apart: two of them sit at (-1800, -1875) um";
                for mode in ["require", "prefer"] {
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &format!("duplicate-mp-stacked-{mode}"),
                        DUPLICATE_MP_STACKED,
                        Some(DUPLICATE_MP_STACKED_DSN),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert_eq!(count, 1);
                    if mode == "require" {
                        assert!(error, "{body}");
                        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                        assert_eq!(body["error"]["operation"], "export_specctra_dsn", "{body}");
                        assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
                        assert!(!dsn && !manifest);
                    } else {
                        assert!(!error, "{body}");
                        assert_eq!(body["method"], "kicad_ipc_snapshot", "{body}");
                        assert!(
                            body["native_bridge_diagnostics"].to_string().contains(reason),
                            "{body}"
                        );
                        assert!(dsn && manifest);
                    }
                }
            }
            "slotted-pads" => {
                // Slotted pads and pads of one copper with different drills adopt
                // KiCad's DSN: each pin keeps its own drill under KiCad's padstack,
                // and Freerouting's session for that DSN plans through the manifest.
                for (label, board, dsn, ses, drills, unique_padstack, offsets) in [
                    (
                        "slotted-pads",
                        SLOTTED_PADS,
                        SLOTTED_PADS_DSN,
                        SLOTTED_PADS_SES,
                        vec![("J1", "1", 600), ("J3", "1", 500), ("J2", "1", 800)],
                        Some(("J1", "1", "J3", "1")),
                        vec![],
                    ),
                    (
                        "padstack-drills",
                        PADSTACK_DRILLS,
                        PADSTACK_DRILLS_DSN,
                        PADSTACK_DRILLS_SES,
                        vec![("J1", "1", 1000), ("J2", "1", 800)],
                        Some(("J1", "1", "J2", "1")),
                        vec![],
                    ),
                    (
                        "custom-drills",
                        CUSTOM_DRILLS,
                        CUSTOM_DRILLS_DSN,
                        CUSTOM_DRILLS_SES,
                        vec![("J1", "1", 500), ("J1", "2", 700)],
                        Some(("J1", "1", "J1", "2")),
                        vec![],
                    ),
                    (
                        "pad-offsets",
                        PAD_OFFSETS,
                        PAD_OFFSETS_DSN,
                        PAD_OFFSETS_SES,
                        vec![("J1", "1", 500), ("J1", "2", 600), ("J2", "2", 500), ("J4", "1", 500)],
                        None,
                        // KiCad's DSN axes: a bottom pad's offset is not negated.
                        vec![
                            ("J1", "1", 200_000, 150_000),
                            ("J2", "1", 300_000, -100_000),
                            ("J4", "1", 150_000, -200_000),
                        ],
                    ),
                ] {
                    for mode in ["require", "prefer"] {
                        let label = format!("{label}-{mode}");
                        let (error, body, count, dsn_written, manifest) =
                            scenario(&root, &label, board, Some(dsn), mode, None, false).await;
                        assert!(!error, "{body}");
                        assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                        assert_eq!(count, 1);
                        assert!(dsn_written && manifest);
                        let case = root.join(&label);
                        let manifest_text =
                            std::fs::read_to_string(case.join("board.dsn.copperpour.json"))
                                .unwrap();
                        let plan = crate::specctra_ses::parse_import_plan(
                            &case.join("board.kicad_pcb"),
                            board,
                            &manifest_text,
                            ses,
                        )
                        .unwrap();
                        assert!(!plan.tracks.is_empty(), "{label}");
                        let written: Value = serde_json::from_str(&manifest_text).unwrap();
                        let pin = |reference: &str, number: &str| {
                            written["components"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .find(|component| component["reference"] == reference)
                                .and_then(|component| {
                                    component["pads"]
                                        .as_array()
                                        .unwrap()
                                        .iter()
                                        .find(|pin| pin["pad_number"] == number)
                                })
                                .unwrap()
                                .clone()
                        };
                        for (reference, number, drill) in &drills {
                            assert_eq!(
                                pin(reference, number)["drill_um"],
                                json!(drill),
                                "{reference}-{number}"
                            );
                        }
                        // KiCad names a pad's padstack by its copper, so pads whose
                        // drills differ share one entry; the manifest has it once.
                        if let Some((a, an, b, bn)) = unique_padstack {
                            assert_eq!(
                                pin(a, an)["padstack_name"],
                                pin(b, bn)["padstack_name"]
                            );
                        }
                        for (reference, number, x_nm, y_nm) in &offsets {
                            let name = pin(reference, number)["padstack_name"].clone();
                            let entry = written["padstacks"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .find(|padstack| padstack["name"] == name)
                                .unwrap();
                            assert_eq!(
                                (&entry["offset_x_nm"], &entry["offset_y_nm"]),
                                (&json!(x_nm), &json!(y_nm)),
                                "{reference}-{number}: {entry}"
                            );
                        }
                        let names = written["padstacks"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|padstack| padstack["name"].as_str().unwrap())
                            .collect::<Vec<_>>();
                        let distinct = names.iter().collect::<std::collections::BTreeSet<_>>();
                        assert_eq!(names.len(), distinct.len(), "{names:?}");
                        assert!(written["padstacks"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|padstack| padstack["purpose"] == "pad")
                            .all(|padstack| padstack["drill_um"].is_null()));
                    }
                }
                // Adoption does not read the keep-outs KiCad writes for holes, so a board
                // with a non-plated slot is not adopted: `require` refuses it, `prefer`
                // writes the Rust DSN, whose slots are keep-outs, and its session plans.
                let reason = "KiCad's native DSN has no keep-out for the non-plated slot of H1; export it with the Rust writer";
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "slotted-holes-require",
                    SLOTTED_HOLES,
                    Some(SLOTTED_HOLES_DSN),
                    "require",
                    None,
                    false,
                )
                .await;
                assert!(error, "{body}");
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
                assert_eq!(count, 1);
                assert!(!dsn && !manifest);
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "slotted-holes-prefer",
                    SLOTTED_HOLES,
                    Some(SLOTTED_HOLES_DSN),
                    "prefer",
                    None,
                    false,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad_ipc_snapshot", "{body}");
                assert_eq!(count, 1);
                assert!(dsn && manifest);
                let case = root.join("slotted-holes-prefer");
                let written = std::fs::read_to_string(case.join("board.dsn")).unwrap();
                assert_eq!(written.matches("(keepout \"\"\n        (path signal").count(), 4, "{written}");
                let manifest_text =
                    std::fs::read_to_string(case.join("board.dsn.copperpour.json")).unwrap();
                let plan = crate::specctra_ses::parse_import_plan(
                    &case.join("board.kicad_pcb"),
                    SLOTTED_HOLES,
                    &manifest_text,
                    SLOTTED_HOLES_SES,
                )
                .unwrap();
                assert!(!plan.tracks.is_empty());
            }
            "back-angles" => {
                for (mode, method, calls) in [
                    ("require", "kicad10_native_actionplugin", 1),
                    ("disable", "kicad_ipc_snapshot", 0),
                ] {
                    let label = format!("back-angles-{mode}");
                    let (error, body, count, dsn, manifest) = scenario(
                        &root, &label, BACK_ANGLES, Some(BACK_ANGLES_DSN), mode, None, false,
                    )
                    .await;
                    assert!(!error, "{body}");
                    assert_eq!(body["method"], method, "{body}");
                    assert_eq!(count, calls);
                    assert!(dsn && manifest);
                    let written = std::fs::read_to_string(root.join(&label).join("board.dsn")).unwrap();
                    assert!(written.contains("(place R4 112000 -40000 back 192.3456789"), "{written}");
                }
            }
            "turn-residue" => {
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "turn-residue",
                    TURN_RESIDUE,
                    Some(TURN_RESIDUE_DSN),
                    "require",
                    None,
                    false,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                assert_eq!(count, 1);
                assert!(dsn && manifest);
                assert_eq!(
                    std::fs::read_to_string(root.join("turn-residue").join("board.dsn")).unwrap(),
                    TURN_RESIDUE_DSN
                );
            }
            "custom-pads" => {
                // KiCad's padstack for each custom pad, from its native DSN.
                let ring = "Cust[T]Pad_300.000000x300.000000_1625.002000x1625.002000_35_um_E46537D40370FB5E1C38ED69ADFEA023";
                let custom_pins = [
                    ("U1", "1", "Cust[T]Pad_143.934000x143.934000_850.000000x250.000000_14_um_58BBD37BE4630ADC2946774BFA4BE1AC"),
                    ("U1", "5", "Cust[T]Pad_143.934000x143.934000_850.000000x250.000000_14_um_C0A698506197181F4B2383E203F9A601"),
                    ("MIC1", "3", ring),
                    // The back copy, whose primitives the board stores mirrored.
                    ("MIC2", "3", ring),
                ];
                for mode in ["require", "prefer"] {
                    let label = format!("custom-pads-{mode}");
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &label,
                        CUSTOM_PADS,
                        Some(CUSTOM_PADS_DSN),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert!(!error, "{body}");
                    assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                    assert_eq!(count, 1);
                    assert!(dsn && manifest);
                    let case = root.join(&label);
                    let manifest_text =
                        std::fs::read_to_string(case.join("board.dsn.copperpour.json")).unwrap();
                    // Freerouting's session for KiCad's DSN plans through
                    // this manifest: its 14 segments and 2 vias.
                    let plan = crate::specctra_ses::parse_import_plan(
                        &case.join("board.kicad_pcb"),
                        CUSTOM_PADS,
                        &manifest_text,
                        CUSTOM_PADS_SES,
                    )
                    .unwrap();
                    assert_eq!((plan.tracks.len(), plan.vias.len()), (14, 2));
                    let written: Value = serde_json::from_str(&manifest_text).unwrap();
                    let components = written["components"].as_array().unwrap();
                    for (reference, number, padstack) in custom_pins {
                        let pin = components
                            .iter()
                            .find(|component| component["reference"] == reference)
                            .and_then(|component| {
                                component["pads"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .find(|pin| pin["pad_number"] == number)
                            })
                            .unwrap();
                        assert_eq!(pin["padstack_name"], padstack, "{reference}-{number}");
                    }
                    assert!(
                        written["supported_profile"]["pad_shapes"]
                            .as_array()
                            .unwrap()
                            .contains(&json!("custom")),
                        "{written}"
                    );
                    let entry = written["padstacks"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|padstack| padstack["name"] == ring)
                        .unwrap();
                    assert_eq!(entry["shape"], "custom", "{entry}");
                    assert_eq!(entry["layers"], json!(["F.Cu"]), "{entry}");
                    assert_eq!((&entry["size_x_um"], &entry["size_y_um"]), (&json!(300), &json!(300)));
                }
                // A custom pad's polygon on another layer is not its copper.
                let moved: &'static str = Box::leak(
                    CUSTOM_PADS_DSN
                        .replacen("(polygon F.Cu 0  -808.588 742.139", "(polygon B.Cu 0  -808.588 742.139", 1)
                        .into_boxed_str(),
                );
                assert_ne!(moved, CUSTOM_PADS_DSN);
                let (error, body, count, dsn, manifest) = scenario(
                    &root, "custom-pads-moved", CUSTOM_PADS, Some(moved), "require", None, false,
                )
                .await;
                let reason = "native DSN changed pad geometry for component 'MIC1' pin '3'";
                assert!(error, "{body}");
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
                assert_eq!(count, 1);
                assert!(!dsn && !manifest);
                // The Rust writer cannot draw them: an expected refusal that
                // names the pad.
                let rust =
                    "pad MIC1-3 has a custom shape, which only KiCad's native Specctra exporter writes";
                let unavailable = "no enabled KiCad 10 native bridge registration was found";
                for (label, dsn, mode, reason) in [
                    ("custom-pads-disable", Some(CUSTOM_PADS_DSN), "disable", rust.to_string()),
                    (
                        "custom-pads-prefer-unavailable",
                        None,
                        "prefer",
                        format!("Rust fallback refused: {rust}; native bridge: {unavailable}"),
                    ),
                ] {
                    let (error, body, count, dsn, manifest) =
                        scenario(&root, label, CUSTOM_PADS, dsn, mode, None, false).await;
                    assert!(error, "{body}");
                    assert_eq!(body["message"], format!("Specctra export refused: {reason}"));
                    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                    assert_eq!(body["error"]["operation"], "export_specctra_dsn", "{body}");
                    assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
                    assert_eq!(count, 0);
                    assert!(!dsn && !manifest);
                }
            }
            "odd-rect-pads" => {
                assert!(ODD_RECT_PADS_DSN.contains("(rect F.Cu -362.5 -261 362.5 261)"));
                for mode in ["require", "prefer"] {
                    let (error, body, count, dsn, manifest) = scenario(
                        &root,
                        &format!("odd-rect-pads-{mode}"),
                        ODD_RECT_PADS,
                        Some(ODD_RECT_PADS_DSN),
                        mode,
                        None,
                        false,
                    )
                    .await;
                    assert!(!error, "{body}");
                    assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                    assert_eq!(count, 1);
                    assert!(dsn && manifest);
                }
            }
            "identical-classes" => {
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "identical-classes",
                    IDENTICAL_CLASSES,
                    Some(IDENTICAL_CLASSES_DSN),
                    "require",
                    None,
                    false,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                assert_eq!(body["routing_class_count"], 2, "{body}");
                assert_eq!(count, 1);
                assert!(dsn && manifest);
            }
            "unused-via" => {
                let ((error, body, count, dsn, manifest), captured) = serve_export(
                    &root,
                    "unused-via",
                    IDENTICAL_CLASSES,
                    Some(UNUSED_VIA_DSN),
                    "require",
                    None,
                    Snapshot::WideVias,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                assert_eq!((count, captured), (1, 0));
                assert!(dsn && manifest);
            }
            "fractional-via" => {
                let ((error, body, count, dsn, manifest), captured) = serve_export(
                    &root,
                    "fractional-via",
                    IDENTICAL_CLASSES,
                    Some(FRACTIONAL_VIA_DSN),
                    "require",
                    None,
                    Snapshot::FractionalVias,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                assert_eq!((count, captured), (1, 0));
                assert!(dsn && manifest);
                let manifest: Value = serde_json::from_str(
                    &std::fs::read_to_string(root.join("fractional-via/board.dsn.copperpour.json"))
                        .unwrap(),
                )
                .unwrap();
                let via = manifest["padstacks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|padstack| padstack["purpose"] == "via")
                    .unwrap();
                assert_eq!(via["name"], "Via[0-1]_800.4:400.2_um", "{via}");
                assert_eq!((&via["size_nm"], &via["drill_nm"]), (&json!(800_400), &json!(400_200)));
            }
            "fractional-pad-sizes" => {
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "fractional-pad-sizes",
                    FRACTIONAL_PAD_SIZES,
                    Some(FRACTIONAL_PAD_SIZES_DSN),
                    "require",
                    None,
                    false,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                assert_eq!(count, 1);
                assert!(dsn && manifest);
            }
            "protected-wiring" => {
                let (error, body, count, dsn, manifest) = scenario(
                    &root,
                    "protected-wiring",
                    PROTECTED_WIRING,
                    Some(PROTECTED_WIRING_DSN),
                    "require",
                    None,
                    false,
                )
                .await;
                assert!(!error, "{body}");
                assert_eq!(body["method"], "kicad10_native_actionplugin", "{body}");
                assert_eq!(count, 1);
                assert!(dsn && manifest);
                let case = root.join("protected-wiring");
                let manifest_text =
                    std::fs::read_to_string(case.join("board.dsn.copperpour.json")).unwrap();
                let board = case.join("board.kicad_pcb");
                assert_eq!(PROTECTED_WIRING_SES.matches("(wire").count(), 12);
                assert_eq!(PROTECTED_WIRING_SES.matches("(type protect)").count(), 4);
                let plan = crate::specctra_ses::parse_import_plan(
                    &board,
                    PROTECTED_WIRING,
                    &manifest_text,
                    PROTECTED_WIRING_SES,
                )
                .unwrap();
                // The 12 wires give 19 tracks, and the 3 vias 3 vias: all are
                // imported, the four protected wires among them, as the same
                // copper as when the session does not mark them.
                assert_eq!((plan.tracks.len(), plan.vias.len()), (19, 3));
                let unmarked = PROTECTED_WIRING_SES.replace("\n          (type protect)", "");
                assert!(!unmarked.contains("(type protect)"));
                let unmarked_plan = crate::specctra_ses::parse_import_plan(
                    &board,
                    PROTECTED_WIRING,
                    &manifest_text,
                    &unmarked,
                )
                .unwrap();
                assert_eq!(plan, unmarked_plan);
            }
            _ => panic!("unknown native-profile test group"),
        }
    });
}

#[test]
fn native_profile_native_first_outside_rust() {
    run_isolated_native_profile("native_profile_native_first_outside_rust", "native-first");
}
#[test]
fn native_profile_disable_never_calls_bridge() {
    run_isolated_native_profile("native_profile_disable_never_calls_bridge", "rust-only");
}
#[test]
fn native_profile_required_unavailable_has_no_rust_fallback() {
    run_isolated_native_profile(
        "native_profile_required_unavailable_has_no_rust_fallback",
        "required-unavailable",
    );
}
#[test]
fn native_profile_prefer_fallback_obeys_rust_limits() {
    run_isolated_native_profile(
        "native_profile_prefer_fallback_obeys_rust_limits",
        "fallback",
    );
}
#[test]
fn native_profile_semantic_failure_is_not_native_success() {
    run_isolated_native_profile(
        "native_profile_semantic_failure_is_not_native_success",
        "validation",
    );
}
#[test]
fn native_profile_common_import_safety_precedes_bridge() {
    run_isolated_native_profile(
        "native_profile_common_import_safety_precedes_bridge",
        "shared",
    );
}
#[test]
fn native_profile_rule_area_grid_refusal_precedes_bridge() {
    run_isolated_native_profile(
        "native_profile_rule_area_grid_refusal_precedes_bridge",
        "rule-area-grid",
    );
}
#[test]
fn native_profile_net_selection_leaves_nets_out_of_routing() {
    run_isolated_native_profile(
        "native_profile_net_selection_leaves_nets_out_of_routing",
        "net-selection",
    );
}
#[test]
fn native_profile_pad_only_rules_export_and_bind_the_manifest() {
    run_isolated_native_profile(
        "native_profile_pad_only_rules_export_and_bind_the_manifest",
        "pad-only-rules",
    );
}
#[test]
fn native_profile_router_rules_export_and_bind_the_manifest() {
    run_isolated_native_profile(
        "native_profile_router_rules_export_and_bind_the_manifest",
        "router-rules",
    );
}
#[test]
fn native_profile_source_revision_is_rechecked() {
    run_isolated_native_profile("native_profile_source_revision_is_rechecked", "revision");
}
#[test]
fn native_profile_fallback_distinguishes_project_data_from_io_failures() {
    run_isolated_native_profile(
        "native_profile_fallback_distinguishes_project_data_from_io_failures",
        "project",
    );
}
#[test]
fn native_profile_outline_errors_follow_what_kicad_writes() {
    run_isolated_native_profile(
        "native_profile_outline_errors_follow_what_kicad_writes",
        "outline-classes",
    );
}

#[test]
fn native_profile_repeated_pad_numbers_adopt_kicads_names() {
    run_isolated_native_profile(
        "native_profile_repeated_pad_numbers_adopt_kicads_names",
        "repeated-pads",
    );
}

/// Slotted pads, pads of one copper with different drills, and non-plated slots through
/// the native bridge: adopted, or refused where KiCad's DSN lacks the slot keep-out.
#[test]
fn native_profile_slotted_pads_export_natively() {
    run_isolated_native_profile(
        "native_profile_slotted_pads_export_natively",
        "slotted-pads",
    );
}

/// Back footprints at finely divided angles export natively, and the Rust writer places
/// them as KiCad does (#1917).
#[test]
fn native_profile_back_angles_export_natively() {
    run_isolated_native_profile("native_profile_back_angles_export_natively", "back-angles");
}

/// Footprints whose pins turn by the rounding noise of their saved angles export natively
/// (#1933).
#[test]
fn native_profile_turn_residue_exports_natively() {
    run_isolated_native_profile(
        "native_profile_turn_residue_exports_natively",
        "turn-residue",
    );
}

/// Custom-shape pads export through KiCad's native exporter and are an
/// expected refusal of the Rust writer (#1465).
#[test]
fn native_profile_custom_pads_export_natively() {
    run_isolated_native_profile("native_profile_custom_pads_export_natively", "custom-pads");
}

/// Rectangular pads of an odd micrometre size export natively (#1592).
#[test]
fn native_profile_odd_rect_pads_export_natively() {
    run_isolated_native_profile(
        "native_profile_odd_rect_pads_export_natively",
        "odd-rect-pads",
    );
}

/// Net classes of the same rules export natively as the classes KiCad wrote (#1880).
#[test]
fn native_profile_identical_classes_export_natively() {
    run_isolated_native_profile(
        "native_profile_identical_classes_export_natively",
        "identical-classes",
    );
}

/// A via that only the empty Default class uses does not stop the export (#1918).
#[test]
fn native_profile_unused_default_via_exports_natively() {
    run_isolated_native_profile(
        "native_profile_unused_default_via_exports_natively",
        "unused-via",
    );
}

/// Vias whose sizes are not whole micrometres export natively (#1935).
#[test]
fn native_profile_fractional_via_exports_natively() {
    run_isolated_native_profile(
        "native_profile_fractional_via_exports_natively",
        "fractional-via",
    );
}

/// Pads whose sizes are not whole micrometres export natively (#1916).
#[test]
fn native_profile_fractional_pad_sizes_export_natively() {
    run_isolated_native_profile(
        "native_profile_fractional_pad_sizes_export_natively",
        "fractional-pad-sizes",
    );
}

/// The Rust writer's DSN has a locked track's width as KiCad writes it (#1996).
#[tokio::test]
async fn rust_export_keeps_a_locked_tracks_fractional_width() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_fractional_width.kicad_pcb"
    );
    let (error, body, ..) =
        scenario(&root, "locked-width", source, None, "disable", None, false).await;
    assert!(!error, "{body}");
    assert_eq!(body["method"], "kicad_ipc_snapshot", "{body}");
    let dsn = std::fs::read_to_string(root.join("locked-width/board.dsn")).unwrap();
    assert!(dsn.contains("(path F.Cu 152.4 "), "{dsn}");
}

/// The Rust writer's DSN has locked tracks and vias where KiCad writes them (#1998).
#[tokio::test]
async fn rust_export_keeps_fractional_locked_positions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_fractional_points.kicad_pcb"
    );
    let (error, body, ..) =
        scenario(&root, "locked-points", source, None, "disable", None, false).await;
    assert!(!error, "{body}");
    assert_eq!(body["method"], "kicad_ipc_snapshot", "{body}");
    let dsn = std::fs::read_to_string(root.join("locked-points/board.dsn")).unwrap();
    for fixed in [
        "(path F.Cu 250 100500 -50000 95123.6 -50047.6)",
        // The via, alone on its line up to its net.
        " 95123.6 -50047.6\n",
    ] {
        assert!(dsn.contains(fixed), "{fixed}: {dsn}");
    }
}

/// A session Freerouting 2.6.0 wrote for KiCad's native DSN imports whole,
/// the wires it marks `(type protect)` included (#1579).
#[test]
fn native_profile_protected_wiring_session_imports() {
    run_isolated_native_profile(
        "native_profile_protected_wiring_session_imports",
        "protected-wiring",
    );
}

#[tokio::test]
async fn native_profile_invalid_mode_types_refuse_in_direct_and_served_calls() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("missing.kicad_pcb");
    let output = temp.path().join("job.dsn");
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(String::new());
    let handler = crate::test_handler(ServerConfig {
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    for value in [
        json!(null),
        json!(1),
        json!(true),
        json!([]),
        json!("invalid-mode"),
    ] {
        let args = json!({"board":board,"output":output,"native_bridge_mode":value});
        let result = handle_export_specctra_dsn(&args, &ctx)
            .await
            .expect("mode refusal before filesystem/IPC");
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        assert!(call(&handler, "export_specctra_dsn", args).await.0);
        assert!(!output.exists());
        assert!(!output.with_extension("dsn.copperpour.json").exists());
    }
}

/// A board, KiCad's native DSN of it, Freerouting's session for that DSN, and
/// KiCad's own import of the session.
struct ApplyCase {
    name: &'static str,
    board: &'static str,
    dsn: &'static str,
    ses: &'static str,
    applied: &'static str,
    created: usize,
    /// The diameter and drill of both nets' via, in mm.
    via: (f64, f64),
}

const CIRCLE_CASE: ApplyCase = ApplyCase {
    name: "circle",
    board: CIRCLE,
    dsn: CIRCLE_DSN,
    ses: SES,
    applied: APPLIED,
    created: 5,
    via: (0.6, 0.3),
};

/// The repeated-pad board, whose native pin names differ from Copperpour's
/// (#386).
const DUPLICATE_MP_CASE: ApplyCase = ApplyCase {
    name: "repeated_pad",
    board: DUPLICATE_MP,
    dsn: DUPLICATE_MP_DSN,
    ses: DUPLICATE_MP_SES,
    applied: DUPLICATE_MP_APPLIED,
    created: 12,
    via: (0.6, 0.3),
};

/// Same stock TO-252-2 on front (`TO-252-2`) and back (`TO-252-2::1`),
/// routed by Freerouting 2.6.0 (#462).
const SAME_FP_BOTH_SIDES_CASE: ApplyCase = ApplyCase {
    name: "same_footprint_both_sides",
    board: SAME_FP_BOTH_SIDES,
    dsn: SAME_FP_BOTH_SIDES_DSN,
    ses: SAME_FP_BOTH_SIDES_SES,
    applied: SAME_FP_BOTH_SIDES_APPLIED,
    created: 27,
    via: (0.6, 0.3),
};

/// Both nets in classes with a 0.8 / 0.4 mm via, so that the Default class's via, which
/// KiCad's DSN and Freerouting 2.6.0's session list, is on no net (#1918).
const UNUSED_VIA_CASE: ApplyCase = ApplyCase {
    name: "unused_via",
    board: IDENTICAL_CLASSES,
    dsn: UNUSED_VIA_DSN,
    ses: UNUSED_VIA_SES,
    applied: UNUSED_VIA_APPLIED,
    created: 60,
    via: (0.8, 0.4),
};

/// Vias that are not whole micrometres: the import places the class's, as KiCad does
/// (#1935).
const FRACTIONAL_VIA_CASE: ApplyCase = ApplyCase {
    name: "fractional_via",
    board: IDENTICAL_CLASSES,
    dsn: FRACTIONAL_VIA_DSN,
    ses: FRACTIONAL_VIA_SES,
    applied: FRACTIONAL_VIA_APPLIED,
    created: 59,
    via: (0.8004, 0.4002),
};

/// KiCad's default netclass on `GND` and `VCC`, the nets of the native fixtures.
fn gnd_vcc_rules() -> copperpour_ipc::IpcEffectiveRoutingRules {
    ["GND", "VCC"]
        .into_iter()
        .map(|n| {
            (
                n.into(),
                copperpour_ipc::IpcRoutingRules {
                    class_name: "Default".into(),
                    constituents: vec!["Default".into()],
                    track_width_mm: Some(0.2),
                    clearance_mm: Some(0.2),
                    via_diameter_mm: Some(0.6),
                    via_drill_mm: Some(0.3),
                },
            )
        })
        .collect()
}

async fn apply_with_manifest(case: &ApplyCase, cli: Option<&str>) {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, case.board).unwrap();
    let mut rules = gnd_vcc_rules();
    for rule in rules.values_mut() {
        (rule.via_diameter_mm, rule.via_drill_mm) = (Some(case.via.0), Some(case.via.1));
    }
    let export = crate::specctra::prepare_export(&board, case.board, &rules)
        .unwrap()
        .adopt_native(case.dsn.into())
        .unwrap();
    let manifest = temp.path().join("board.manifest.json");
    let ses = temp.path().join("board.ses");
    std::fs::write(&manifest, &export.manifest).unwrap();
    std::fs::write(&ses, case.ses).unwrap();
    let fake = crate::tools::cli::test_support::write_script(
        temp.path(),
        "drc-stub",
        "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; done\nprintf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\n",
        "@exit /b 1\r\n",
    );
    let (board_source, applied) = (case.board, case.applied);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let commits = Arc::new(Mutex::new(Vec::new()));
    let observed_commits = commits.clone();
    let ipc = spawn_kicad_holding_items(
        &board,
        vec!["", "GND", "VCC"],
        store.clone(),
        |_| {},
        move |command, held| {
            if command.type_url.ends_with("BeginCommit") || command.type_url.ends_with("EndCommit")
            {
                observed_commits
                    .lock()
                    .unwrap()
                    .push(command.type_url.clone());
            }
            command.type_url.ends_with("SaveDocumentToString").then(|| {
                pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: if held.creates == 0 {
                            board_source.into()
                        } else {
                            applied.into()
                        },
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                )
            })
        },
    );
    let handler = crate::test_handler(ServerConfig {
        ipc_address: ipc.address().into(),
        kicad_cli: cli
            .map(str::to_string)
            .unwrap_or_else(|| fake.to_string_lossy().into_owned()),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let candidate = temp.path().join("candidate.kicad_pcb");
    // A stale manifest must refuse before even opening a route transaction.
    let mut stale: Value = serde_json::from_str(&export.manifest).unwrap();
    stale["source_sha256"] = json!("0".repeat(64));
    std::fs::write(&manifest, stale.to_string()).unwrap();
    let (error,body)=call(&handler,"apply_specctra_ses",json!({"board":board,"ses_path":ses,"manifest_path":manifest,"candidate_output_path":candidate})).await;
    assert!(error, "{body}");
    assert_eq!(store.lock().unwrap().creates, 0);
    assert!(commits.lock().unwrap().is_empty());
    assert!(!candidate.exists());
    std::fs::write(&manifest, export.manifest).unwrap();
    let (error,body)=call(&handler,"apply_specctra_ses",json!({"board":board,"ses_path":ses,"manifest_path":manifest,"candidate_output_path":candidate})).await;
    assert!(!error, "{body}");
    assert_eq!(body["created_count"], case.created);
    assert_eq!(
        commits
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.ends_with("BeginCommit"))
            .count(),
        1
    );
    assert_eq!(
        commits
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.ends_with("EndCommit"))
            .count(),
        1
    );
    assert_eq!(body["undo_description"], "Import Freerouting SES");
    assert_eq!(std::fs::read_to_string(&candidate).unwrap(), case.applied);
    assert_eq!(std::fs::read_to_string(&board).unwrap(), case.board);
    // Compare the IPC-created geometry against KiCad's actual SES import, not
    // against the planner's own arithmetic. Native UUIDs/order need not agree.
    let tree = copperpour_sexp::parse_sexp(case.applied).unwrap();
    let mm_to_nm = |value: f64| (value * 1_000_000.0).round() as i64;
    let mut expected_tracks = tree
        .find_all("segment")
        .into_iter()
        .map(|segment| {
            let at =
                |tag: &str, index| mm_to_nm(segment.find(tag).unwrap().get_f64(index).unwrap());
            let mut ends = [
                (at("start", 1), at("start", 2)),
                (at("end", 1), at("end", 2)),
            ];
            ends.sort();
            (
                ends,
                at("width", 1),
                segment.find_str("layer").unwrap().to_string(),
                segment.find_str("net").unwrap().to_string(),
            )
        })
        .collect::<Vec<_>>();
    let mut expected_vias = tree
        .find_all("via")
        .into_iter()
        .map(|via| {
            let at = via.find("at").unwrap();
            (
                mm_to_nm(at.get_f64(1).unwrap()),
                mm_to_nm(at.get_f64(2).unwrap()),
                mm_to_nm(via.find("size").unwrap().get_f64(1).unwrap()),
                mm_to_nm(via.find("drill").unwrap().get_f64(1).unwrap()),
                via.find_str("net").unwrap().to_string(),
            )
        })
        .collect::<Vec<_>>();
    let mut actual_tracks = Vec::new();
    let mut actual_vias = Vec::new();
    for item in &store.lock().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Track") {
            let track = kiapi::board::types::Track::decode(item.value.as_slice()).unwrap();
            let net = track.net.as_ref().unwrap().name.clone();
            let a = track.start.unwrap();
            let b = track.end.unwrap();
            let mut ends = [(a.x_nm, a.y_nm), (b.x_nm, b.y_nm)];
            ends.sort();
            actual_tracks.push((
                ends,
                track.width.unwrap().value_nm,
                copperpour_ipc::builders::layer_name(
                    kiapi::board::types::BoardLayer::try_from(track.layer).unwrap(),
                )
                .unwrap()
                .to_string(),
                net,
            ));
        } else if item.type_url.ends_with("kiapi.board.types.Via") {
            let via = kiapi::board::types::Via::decode(item.value.as_slice()).unwrap();
            let pos = via.position.unwrap();
            let ps = via.pad_stack.unwrap();
            let size_nm = ps.copper_layers[0].size.as_ref().unwrap().x_nm;
            let drill_nm = ps.drill.as_ref().unwrap().diameter.as_ref().unwrap().x_nm;
            let net = via.net.as_ref().unwrap().name.clone();
            actual_vias.push((pos.x_nm, pos.y_nm, size_nm, drill_nm, net));
        } else {
            panic!("unexpected created item type: {}", item.type_url);
        }
    }
    expected_tracks.sort();
    actual_tracks.sort();
    assert_eq!(actual_tracks, expected_tracks);
    expected_vias.sort();
    actual_vias.sort();
    assert_eq!(actual_vias, expected_vias);
    if cli.is_some() {
        assert_eq!(body["drc"]["unconnected_items"], 0, "{body}");
        eprintln!("NATIVE_DRC {}: {}", case.name, body["drc"]);
    }
}

#[tokio::test]
async fn native_profile_circle_manifest_applies_its_native_session() {
    apply_with_manifest(&CIRCLE_CASE, None).await;
}

/// Freerouting's session for KiCad's native DSN of the repeated-pad board
/// applies through the manifest that carries KiCad's pin names (#386).
#[tokio::test]
async fn native_profile_repeated_pad_manifest_applies_its_native_session() {
    apply_with_manifest(&DUPLICATE_MP_CASE, None).await;
}

/// Freerouting 2.6.0's session for a board with the same footprint on both
/// sides (`TO-252-2` and `TO-252-2::1`) applies through the served
/// `apply_specctra_ses` handler and matches KiCad's own import (#462).
#[tokio::test]
async fn native_profile_same_footprint_both_sides_applies_its_native_session() {
    apply_with_manifest(&SAME_FP_BOTH_SIDES_CASE, None).await;
}

/// A session that lists the Default class's via, which no net uses, applies through the
/// served `apply_specctra_ses` handler and matches KiCad's own import (#1918).
#[tokio::test]
async fn native_profile_unused_via_manifest_applies_its_native_session() {
    apply_with_manifest(&UNUSED_VIA_CASE, None).await;
}

/// KiCad's native DSN of vias that are not whole micrometres exports, and its session
/// applies through the served `apply_specctra_ses` handler with the class's vias, matching
/// KiCad's own import (#1935).
#[tokio::test]
async fn native_profile_fractional_via_manifest_applies_its_native_session() {
    apply_with_manifest(&FRACTIONAL_VIA_CASE, None).await;
}

/// A Freerouting 2.5.0-style session collapsing `TO-252-2::1` onto `TO-252-2`
/// is refused by served `apply_specctra_ses` before opening a commit (#462).
#[tokio::test]
async fn native_profile_same_footprint_both_sides_refuses_collapsed_image_session() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, SAME_FP_BOTH_SIDES).unwrap();
    let rules = gnd_vcc_rules();
    let export = crate::specctra::prepare_export(&board, SAME_FP_BOTH_SIDES, &rules)
        .unwrap()
        .adopt_native(SAME_FP_BOTH_SIDES_DSN.into())
        .unwrap();
    let manifest = temp.path().join("board.manifest.json");
    let ses = temp.path().join("board.ses");
    std::fs::write(&manifest, &export.manifest).unwrap();
    let collapsed = crate::specctra::test_collapse_second_to252_image(SAME_FP_BOTH_SIDES_SES);
    std::fs::write(&ses, collapsed).unwrap();

    let fake = crate::tools::cli::test_support::write_script(
        temp.path(),
        "drc-stub",
        "#!/bin/sh\nexit 0\n",
        "@exit /b 0\r\n",
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let commits = Arc::new(Mutex::new(Vec::new()));
    let observed_commits = commits.clone();
    let ipc = spawn_kicad_holding_items(
        &board,
        vec!["", "GND", "VCC"],
        store.clone(),
        |_| {},
        move |command, _held| {
            if command.type_url.ends_with("BeginCommit") || command.type_url.ends_with("EndCommit")
            {
                observed_commits
                    .lock()
                    .unwrap()
                    .push(command.type_url.clone());
            }
            command.type_url.ends_with("SaveDocumentToString").then(|| {
                pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: SAME_FP_BOTH_SIDES.into(),
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                )
            })
        },
    );
    let handler = crate::test_handler(ServerConfig {
        ipc_address: ipc.address().into(),
        kicad_cli: fake.to_string_lossy().into_owned(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let candidate = temp.path().join("candidate.kicad_pcb");
    let (error, body) = call(
        &handler,
        "apply_specctra_ses",
        json!({
            "board": board,
            "ses_path": ses,
            "manifest_path": manifest,
            "candidate_output_path": candidate
        }),
    )
    .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], ses.display().to_string(), "{body}");
    let reason = body["error"]["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("SES image for 'U2' changed from 'TO-252-2::1' to 'TO-252-2'"),
        "{body}"
    );
    assert_eq!(store.lock().unwrap().creates, 0);
    assert!(commits.lock().unwrap().is_empty());
    assert!(!candidate.exists());
}

#[tokio::test]
#[ignore = "native KiCad CLI smoke; requires kicad-cli"]
async fn native_profile_circle_manifest_apply_with_native_drc() {
    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());
    let version = std::process::Command::new(&cli)
        .arg("version")
        .output()
        .expect("native kicad-cli required");
    assert!(version.status.success());
    apply_with_manifest(&CIRCLE_CASE, Some(&cli)).await;
}

#[tokio::test]
#[ignore = "native KiCad CLI smoke; requires kicad-cli"]
async fn native_profile_same_footprint_both_sides_apply_with_native_drc() {
    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());
    let version = std::process::Command::new(&cli)
        .arg("version")
        .output()
        .expect("native kicad-cli required");
    assert!(version.status.success());
    apply_with_manifest(&SAME_FP_BOTH_SIDES_CASE, Some(&cli)).await;
}
