//! Served-dispatch tests for live KiCad 11 reads in `get_design_rules` and
//! `list_custom_rules` (#1896).

use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi::{
    self,
    board::{
        BoardDesignRules, CustomRule, CustomRuleConstraint, CustomRuleConstraintOption,
        CustomRuleConstraintType, CustomRuleDisallowSettings, CustomRuleDisallowType,
        CustomRuleLayerMode, CustomRuleReturnPathSettings, MinimumConstraints,
        commands::{CustomRulesResponse, CustomRulesStatus},
        custom_rule::LayerCondition,
        custom_rule_constraint::Value as ConstraintValue,
        types::{BoardLayer, ZoneConnectionStyle},
    },
    common::{
        ApiResponse, ApiResponseStatus, ApiStatusCode,
        types::{Distance, MinOptMax, RuleSeverity},
    },
};
use copperpour_tool_api::test_support::{
    MockIpcServer, board_mock::spawn_kicad_holding_board_with_reply_override, result_json,
    served_call,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const KICAD_10_VERSION: &str = "10.0.9";
const KICAD_11_VERSION: &str = "11.0.0-rc1";

fn fixture_project(dir: &Path) -> PathBuf {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("copperpour-sexp/tests/fixtures/placement");
    let board = dir.join("placement_fixture.kicad_pcb");
    let project = dir.join("placement_fixture.kicad_pro");
    std::fs::copy(fixtures.join("placement_fixture.kicad_pcb"), &board).unwrap();
    std::fs::copy(fixtures.join("placement_fixture.kicad_pro"), &project).unwrap();
    board
}

fn live_constraints() -> MinimumConstraints {
    let d = |value_nm| Some(Distance { value_nm });
    MinimumConstraints {
        min_clearance: d(321_000),
        min_track_width: d(234_000),
        min_through_drill: d(345_000),
        min_via_size: d(567_000),
        hole_to_hole_min: d(275_000),
        min_via_annular_width: d(125_000),
        hole_clearance: d(300_000),
        copper_edge_clearance: d(650_000),
        min_silk_text_height: d(950_000),
        min_silk_text_thickness: d(115_000),
        ..Default::default()
    }
}

fn rich_custom_rules() -> Vec<CustomRule> {
    let num = |min, opt, max| Some(ConstraintValue::Numeric(MinOptMax { min, opt, max }));
    vec![
        CustomRule {
            name: "AllTypes".into(),
            condition: "A.Type == 'Track'".into(),
            severity: RuleSeverity::RsWarning as i32,
            comments: Some("comment line 1".into()),
            layer_condition: Some(LayerCondition::LayerMode(
                CustomRuleLayerMode::CrlmOuter as i32,
            )),
            constraints: vec![
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctClearance as i32,
                    name: Some("gap".into()),
                    value: num(Some(350_000), None, None),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctTrackAngle as i32,
                    value: num(Some(45), None, Some(135)),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctViaCount as i32,
                    value: num(None, None, Some(3)),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctHoleAspectRatio as i32,
                    value: num(None, None, Some(8_500)),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctMicroviaStackDepth as i32,
                    value: num(None, None, Some(2)),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctLength as i32,
                    options: vec![CustomRuleConstraintOption::CrcoTimeDomain as i32],
                    value: num(Some(100_000_000), Some(150_000_000), Some(200_000_000)),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctSkew as i32,
                    options: vec![
                        CustomRuleConstraintOption::CrcoSkewWithinDiffPairs as i32,
                        CustomRuleConstraintOption::CrcoTimeDomain as i32,
                    ],
                    value: num(None, None, Some(10_000_000)),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctDiffPairIntraSkew as i32,
                    value: num(None, None, Some(50_000)),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctDisallow as i32,
                    value: Some(ConstraintValue::Disallow(CustomRuleDisallowSettings {
                        types: vec![
                            CustomRuleDisallowType::CrdtThroughVias as i32,
                            CustomRuleDisallowType::CrdtPads as i32,
                        ],
                    })),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctZoneConnection as i32,
                    value: Some(ConstraintValue::ZoneConnection(
                        ZoneConnectionStyle::ZcsThermal as i32,
                    )),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctAssertion as i32,
                    value: Some(ConstraintValue::AssertionExpression(
                        "A.Width >= 0.1mm".into(),
                    )),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctNetChainReturnPath as i32,
                    value: Some(ConstraintValue::ReturnPath(CustomRuleReturnPathSettings {
                        reference_layer: "B.Cu".into(),
                        reference_net: "GND".into(),
                    })),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctViaDangling as i32,
                    value: num(None, None, None),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctLineWidth as i32,
                    value: num(Some(120_000), None, None),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctSolderPasteRelMargin as i32,
                    value: num(Some(-100), None, None),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: 999,
                    value: num(Some(42), None, None),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctNetChainReturnPath as i32,
                    value: Some(ConstraintValue::ReturnPath(CustomRuleReturnPathSettings {
                        reference_layer: "In1.Cu".into(),
                        reference_net: String::new(),
                    })),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctZoneConnection as i32,
                    value: Some(ConstraintValue::ZoneConnection(
                        ZoneConnectionStyle::ZcsFull as i32,
                    )),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctZoneConnection as i32,
                    value: Some(ConstraintValue::ZoneConnection(
                        ZoneConnectionStyle::ZcsNone as i32,
                    )),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctZoneConnection as i32,
                    value: Some(ConstraintValue::ZoneConnection(
                        ZoneConnectionStyle::ZcsPthThermal as i32,
                    )),
                    ..Default::default()
                },
                CustomRuleConstraint {
                    r#type: CustomRuleConstraintType::CrctDisallow as i32,
                    value: Some(ConstraintValue::Disallow(CustomRuleDisallowSettings {
                        types: vec![99],
                    })),
                    ..Default::default()
                },
            ],
        },
        CustomRule {
            name: "SingleLayer".into(),
            severity: RuleSeverity::RsError as i32,
            layer_condition: Some(LayerCondition::SingleLayer(BoardLayer::BlFCu as i32)),
            constraints: vec![CustomRuleConstraint {
                r#type: CustomRuleConstraintType::CrctTrackWidth as i32,
                value: num(Some(250_000), None, None),
                ..Default::default()
            }],
            ..Default::default()
        },
        CustomRule {
            name: "InnerLayer".into(),
            severity: RuleSeverity::RsExclusion as i32,
            layer_condition: Some(LayerCondition::LayerMode(
                CustomRuleLayerMode::CrlmInner as i32,
            )),
            constraints: vec![CustomRuleConstraint {
                r#type: CustomRuleConstraintType::CrctEdgeClearance as i32,
                value: num(Some(500_000), None, None),
                ..Default::default()
            }],
            ..Default::default()
        },
        CustomRule {
            name: "UnreportedLayer".into(),
            severity: 77,
            layer_condition: Some(LayerCondition::SingleLayer(999)),
            constraints: vec![CustomRuleConstraint {
                r#type: CustomRuleConstraintType::CrctHoleClearance as i32,
                value: num(Some(400_000), None, None),
                ..Default::default()
            }],
            ..Default::default()
        },
        CustomRule {
            name: "NoLayerCondition".into(),
            severity: RuleSeverity::RsError as i32,
            layer_condition: None,
            constraints: vec![CustomRuleConstraint {
                r#type: CustomRuleConstraintType::CrctClearance as i32,
                value: num(Some(200_000), None, None),
                ..Default::default()
            }],
            ..Default::default()
        },
        CustomRule {
            name: "UnknownLayerMode".into(),
            severity: RuleSeverity::RsWarning as i32,
            layer_condition: Some(LayerCondition::LayerMode(
                CustomRuleLayerMode::CrlmUnknown as i32,
            )),
            constraints: vec![CustomRuleConstraint {
                r#type: CustomRuleConstraintType::CrctTrackWidth as i32,
                value: num(Some(150_000), None, None),
                ..Default::default()
            }],
            ..Default::default()
        },
    ]
}

#[derive(Clone)]
enum MockReply {
    BoardRules(Option<MinimumConstraints>),
    CustomRules(CustomRulesResponse),
    Status(ApiStatusCode, &'static str),
}

struct Setup {
    _dir: tempfile::TempDir,
    board: PathBuf,
    _mock: Option<MockIpcServer>,
    asked: Arc<Mutex<Vec<String>>>,
    handler: McpHandler,
}

impl Setup {
    async fn new(version: &'static str, reply: MockReply) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_project(dir.path());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asked_ref = Arc::clone(&asked);
        let reply_ref = reply.clone();
        let mock = spawn_kicad_holding_board_with_reply_override(
            &board,
            Vec::new(),
            move |command| {
                let short = command
                    .type_url
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .to_string();
                if short == "GetBoardDesignRules" || short == "GetCustomDesignRules" {
                    asked_ref.lock().unwrap().push(short.clone());
                    return match &reply_ref {
                        MockReply::Status(code, message) => Some(status_reply(*code, message)),
                        _ => None,
                    };
                }
                None
            },
            move |command| {
                let short = command.type_url.rsplit('.').next().unwrap_or("");
                match &reply {
                    MockReply::BoardRules(constraints) if short == "GetBoardDesignRules" => {
                        Some(pack_any(
                            &kiapi::board::commands::BoardDesignRulesResponse {
                                rules: Some(BoardDesignRules {
                                    constraints: *constraints,
                                    ..Default::default()
                                }),
                                ..Default::default()
                            },
                            "kiapi.board.commands.BoardDesignRulesResponse",
                        ))
                    }
                    MockReply::CustomRules(response) if short == "GetCustomDesignRules" => Some(
                        pack_any(response, "kiapi.board.commands.CustomRulesResponse"),
                    ),
                    _ if short == "GetVersion" => Some(pack_any(
                        &kiapi::common::commands::GetVersionResponse {
                            version: Some(kiapi::common::types::KiCadVersion {
                                major: if version.starts_with("11.") { 11 } else { 10 },
                                minor: 0,
                                patch: 0,
                                full_version: version.into(),
                            }),
                        },
                        "kiapi.common.commands.GetVersionResponse",
                    )),
                    _ => None,
                }
            },
        );
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ipc_address: mock.address().to_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
        Self {
            _dir: dir,
            board,
            _mock: Some(mock),
            asked,
            handler,
        }
    }

    async fn call(&self, tool: &str, mut args: Value) -> (bool, Value) {
        args["board"] = json!(self.board);
        let result = served_call(&self.handler, tool, args).await;
        (result.is_error, result_json(&result))
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn status_reply(code: ApiStatusCode, message: &str) -> ApiResponse {
    ApiResponse {
        status: Some(ApiResponseStatus {
            status: code as i32,
            error_message: message.into(),
        }),
        header: None,
        message: None,
    }
}

#[tokio::test]
async fn get_design_rules_reads_live_kicad11_board_and_reports_ipc_provenance() {
    let setup = Setup::new(
        KICAD_11_VERSION,
        MockReply::BoardRules(Some(live_constraints())),
    )
    .await;

    for source in [json!(null), json!("auto"), json!("live")] {
        let mut args = json!({});
        if !source.is_null() {
            args["board_source"] = source.clone();
        }
        let (is_error, body) = setup.call("get_design_rules", args).await;
        assert!(!is_error, "{source}: {body:#}");
        // Distinct from placement_fixture.kicad_pro (e.g. min_clearance 0.0).
        assert_eq!(
            body["rules"],
            json!({
                "min_clearance": 0.321,
                "min_trace_width": 0.234,
                "min_via_drill": 0.345,
                "min_via_size": 0.567,
                "min_hole_to_hole": 0.275,
                "min_via_annular_width": 0.125,
                "min_hole_clearance": 0.3,
                "min_copper_edge_clearance": 0.65,
                "min_text_height": 0.95,
                "min_text_thickness": 0.115
            }),
            "{source}: {body:#}"
        );
        assert_eq!(body["sources"], json!({ "rules": "ipc" }));
        assert_eq!(body["source_evidence"]["board_state"], "ipc");
        assert_eq!(
            body["source_evidence"]["excludes_unsaved_editor_state"],
            false
        );
    }
    assert_eq!(setup.asked().len(), 3);
}

#[tokio::test]
async fn get_design_rules_refuses_missing_constraints_without_falling_back() {
    let setup = Setup::new(KICAD_11_VERSION, MockReply::BoardRules(None)).await;
    let (is_error, body) = setup.call("get_design_rules", json!({})).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body:#}");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("holds no constraints"),
        "{body:#}"
    );
}

#[tokio::test]
async fn get_design_rules_handles_kicad10_unsupported_per_board_source() {
    for code in [ApiStatusCode::AsUnhandled, ApiStatusCode::AsUnimplemented] {
        let setup = Setup::new(KICAD_10_VERSION, MockReply::Status(code, "unknown command")).await;

        let (is_error, live) = setup
            .call("get_design_rules", json!({ "board_source": "live" }))
            .await;
        assert!(is_error, "{code:?}: {live:#}");
        assert_eq!(live["error"]["kind"], "unsupported_capability", "{live:#}");
        assert_eq!(live["error"]["capability"], "live_design_rules");
        assert_eq!(live["error"]["kicad_version"], KICAD_10_VERSION);

        let (is_error, auto) = setup
            .call("get_design_rules", json!({ "board_source": "auto" }))
            .await;
        assert!(!is_error, "{code:?}: {auto:#}");
        // Fixture's saved min_clearance is 0.0.
        assert_eq!(auto["rules"]["min_clearance"], 0.0);
        assert_eq!(auto["sources"], json!({ "rules": "project_file" }));
        assert_eq!(auto["source_evidence"]["board_state"], "project_file");
        assert_eq!(
            auto["source_evidence"]["reason"],
            "live_capability_unsupported"
        );
        assert_eq!(
            auto["source_evidence"]["excludes_unsaved_editor_state"],
            true
        );
    }
}

#[tokio::test]
async fn get_design_rules_refuses_non_unsupported_ipc_error_and_saved_skips_ipc() {
    // Before any live observation, `saved` skips IPC and reports `explicitly_requested`.
    let fresh = Setup::new(
        KICAD_11_VERSION,
        MockReply::BoardRules(Some(live_constraints())),
    )
    .await;
    let (is_error, saved_fresh) = fresh
        .call("get_design_rules", json!({ "board_source": "saved" }))
        .await;
    assert!(!is_error, "{saved_fresh:#}");
    assert_eq!(saved_fresh["sources"], json!({ "rules": "project_file" }));
    assert_eq!(
        saved_fresh["source_evidence"]["reason"],
        "explicitly_requested"
    );
    assert!(fresh.asked().is_empty());

    let busy = Setup::new(
        KICAD_11_VERSION,
        MockReply::Status(ApiStatusCode::AsBusy, "dialog open"),
    )
    .await;
    let (is_error, body) = busy.call("get_design_rules", json!({})).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");

    let (is_error, saved) = busy
        .call("get_design_rules", json!({ "board_source": "saved" }))
        .await;
    assert!(!is_error, "{saved:#}");
    assert_eq!(saved["sources"], json!({ "rules": "project_file" }));
    // The preceding `auto` call already resolved the exact board open in KiCad.
    assert_eq!(
        saved["source_evidence"]["reason"],
        "explicitly_requested_after_live_observation"
    );
    // Only the first `auto` call asked KiCad; `saved` skipped IPC.
    assert_eq!(busy.asked(), vec!["GetBoardDesignRules"]);

    // After a live observation, `saved` records that stronger disclosure.
    let mut live = Setup::new(
        KICAD_11_VERSION,
        MockReply::BoardRules(Some(live_constraints())),
    )
    .await;
    let (is_error, _) = live.call("get_design_rules", json!({})).await;
    assert!(!is_error);
    let (is_error, saved_after) = live
        .call("get_design_rules", json!({ "board_source": "saved" }))
        .await;
    assert!(!is_error, "{saved_after:#}");
    assert_eq!(
        saved_after["source_evidence"]["reason"],
        "explicitly_requested_after_live_observation"
    );

    // Dropping KiCad after live observation refuses `auto` with unsafe_file_fallback.
    live._mock.take();
    let (is_error, lost) = live.call("get_design_rules", json!({})).await;
    assert!(is_error, "{lost:#}");
    assert_eq!(lost["error"]["kind"], "unsafe_file_fallback", "{lost:#}");

    // Invalid board_source is rejected before IPC.
    let (is_error, bad) = live
        .call("get_design_rules", json!({ "board_source": "bogus" }))
        .await;
    assert!(is_error, "{bad:#}");
    assert_eq!(bad["error"]["kind"], "invalid_argument", "{bad:#}");
}

#[tokio::test]
async fn list_custom_rules_decodes_live_kicad11_rules_and_all_statuses() {
    let setup = Setup::new(
        KICAD_11_VERSION,
        MockReply::CustomRules(CustomRulesResponse {
            status: CustomRulesStatus::CrsValid as i32,
            rules: rich_custom_rules(),
            error_text: String::new(),
        }),
    )
    .await;
    // Write a different saved .kicad_dru on disk to prove IPC answered.
    std::fs::write(
        setup.board.with_extension("kicad_dru"),
        "(version 1)\n(rule \"SavedOnly\" (constraint clearance (min 9mm)))\n",
    )
    .unwrap();

    for source in [json!("auto"), json!("live")] {
        let (is_error, body) = setup
            .call("list_custom_rules", json!({ "board_source": source }))
            .await;
        assert!(!is_error, "{source}: {body:#}");
        assert_eq!(body["exists"], true);
        assert_eq!(body["count"], 6);
        assert_eq!(body["faults"], json!([]));
        assert_eq!(body["sources"], json!({ "rules": "ipc" }));
        assert_eq!(body["source_evidence"]["board_state"], "ipc");
        assert_eq!(
            body["source_evidence"]["excludes_unsaved_editor_state"],
            false
        );

        let all = &body["rules"][0];
        assert_eq!(all["name"], "AllTypes");
        assert_eq!(all["line"], json!(null));
        assert_eq!(all["text"], json!(null));
        assert_eq!(all["severity"], "warning");
        assert_eq!(all["condition"], "A.Type == 'Track'");
        assert_eq!(all["layer"], "outer");
        assert_eq!(all["comments"], "comment line 1");
        let constraints = all["constraints"].as_array().unwrap();
        assert_eq!(
            constraints[0],
            json!({ "type": "clearance", "name": "gap", "min": 0.35, "unit": "mm" })
        );
        assert_eq!(
            constraints[1],
            json!({ "type": "track_angle", "min": 45, "max": 135, "unit": "deg" })
        );
        assert_eq!(constraints[2], json!({ "type": "via_count", "max": 3 }));
        assert_eq!(
            constraints[3],
            json!({ "type": "hole_aspect_ratio", "max": 8.5, "unit": "ratio" })
        );
        assert_eq!(
            constraints[4],
            json!({ "type": "microvia_stack_depth", "max": 2 })
        );
        assert_eq!(
            constraints[5],
            json!({ "type": "length", "min": 100.0, "opt": 150.0, "max": 200.0, "unit": "ps" })
        );
        assert_eq!(
            constraints[6],
            json!({ "type": "skew", "within_diff_pairs": true, "max": 10.0, "unit": "ps" })
        );
        assert_eq!(
            constraints[7],
            json!({ "type": "skew", "within_diff_pairs": true, "max": 0.05, "unit": "mm" })
        );
        assert_eq!(
            constraints[8],
            json!({ "type": "disallow", "items": ["through_via", "pad"] })
        );
        assert_eq!(
            constraints[9],
            json!({ "type": "zone_connection", "zone_connection": "thermal_reliefs" })
        );
        assert_eq!(
            constraints[10],
            json!({ "type": "assertion", "assertion": "A.Width >= 0.1mm" })
        );
        assert_eq!(
            constraints[11],
            json!({ "type": "return_path", "reference_layer": "B.Cu", "reference_net": "GND" })
        );
        assert_eq!(constraints[12], json!({ "type": "via_dangling" }));
        assert_eq!(
            constraints[13],
            json!({ "type": "line_width", "min": 0.12, "unit": "mm" })
        );
        assert_eq!(
            constraints[14],
            json!({ "type": "solder_paste_rel_margin", "min": -100 })
        );
        assert_eq!(constraints[15], json!({ "type": "unknown_999", "min": 42 }));
        assert_eq!(
            constraints[16],
            json!({ "type": "return_path", "reference_layer": "In1.Cu" })
        );
        assert_eq!(
            constraints[17],
            json!({ "type": "zone_connection", "zone_connection": "solid" })
        );
        assert_eq!(
            constraints[18],
            json!({ "type": "zone_connection", "zone_connection": "none" })
        );
        assert_eq!(
            constraints[19],
            json!({ "type": "zone_connection", "zone_connection": "unknown_5" })
        );
        assert_eq!(
            constraints[20],
            json!({ "type": "disallow", "items": ["unknown_99"] })
        );

        assert_eq!(body["rules"][1]["layer"], "F.Cu");
        assert_eq!(body["rules"][1]["condition"], json!(null));
        assert_eq!(body["rules"][1]["severity"], "error");
        assert_eq!(body["rules"][2]["layer"], "inner");
        assert_eq!(body["rules"][2]["severity"], "exclusion");
        assert_eq!(body["rules"][3]["layer"], "unknown_999");
        assert_eq!(body["rules"][3]["severity"], "unknown_77");

        for idx in 0..=3 {
            let rule = &body["rules"][idx];
            assert_eq!(rule["layer_reported"], true, "rule {idx}: {rule:#}");
            assert!(rule.get("layer_note").is_none(), "rule {idx}: {rule:#}");
        }
        for (idx, name) in [(4, "NoLayerCondition"), (5, "UnknownLayerMode")] {
            let rule = &body["rules"][idx];
            assert_eq!(rule["name"], name, "rule {idx}: {rule:#}");
            assert_eq!(rule["layer"], json!(null), "rule {idx}: {rule:#}");
            assert_eq!(rule["layer_reported"], false, "rule {idx}: {rule:#}");
            let note = rule["layer_note"].as_str().expect("layer_note string");
            assert!(note.contains("cannot distinguish"), "{rule:#}");
            assert!(note.contains("board_source='saved'"), "{rule:#}");
        }
    }

    // board_source='saved' skips IPC and returns the saved file's line/text slice.
    let (is_error, saved) = setup
        .call("list_custom_rules", json!({ "board_source": "saved" }))
        .await;
    assert!(!is_error, "{saved:#}");
    assert_eq!(saved["rules"][0]["name"], "SavedOnly");
    assert_eq!(saved["rules"][0]["line"], 2);
    assert!(saved["rules"][0]["text"].is_string());
    assert_eq!(saved["sources"]["rules"], "custom_rules_file");
    assert_eq!(
        saved["source_evidence"]["reason"],
        "explicitly_requested_after_live_observation"
    );
    assert_eq!(setup.asked().len(), 2);

    // CRS_NONE reports exists: false.
    let none = Setup::new(
        KICAD_11_VERSION,
        MockReply::CustomRules(CustomRulesResponse {
            status: CustomRulesStatus::CrsNone as i32,
            rules: vec![],
            error_text: String::new(),
        }),
    )
    .await;
    let (is_error, body) = none.call("list_custom_rules", json!({})).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["exists"], false);
    assert_eq!(body["count"], 0);
    assert_eq!(body["faults"], json!([]));
    assert_eq!(body["sources"], json!({ "rules": "ipc" }));

    // CRS_INVALID reports exists: true with KiCad's error_text (or default).
    for (error_text, expected) in [
        (
            "ERROR: Missing ')' on line 4",
            "ERROR: Missing ')' on line 4",
        ),
        ("", "KiCad reported the custom rules file as invalid"),
    ] {
        let invalid = Setup::new(
            KICAD_11_VERSION,
            MockReply::CustomRules(CustomRulesResponse {
                status: CustomRulesStatus::CrsInvalid as i32,
                rules: vec![],
                error_text: error_text.into(),
            }),
        )
        .await;
        let (is_error, body) = invalid.call("list_custom_rules", json!({})).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["exists"], true);
        assert_eq!(body["count"], 0);
        assert_eq!(body["faults"], json!([expected]));
        assert_eq!(body["sources"], json!({ "rules": "ipc" }));
    }

    // CRS_UNKNOWN and unrecognized statuses are refused via malformed_reply_result (handler_error), never falling back.
    for (status, expected_reason) in [
        (CustomRulesStatus::CrsUnknown as i32, "unexpected status 0"),
        (99, "unexpected status 99"),
    ] {
        let unknown = Setup::new(
            KICAD_11_VERSION,
            MockReply::CustomRules(CustomRulesResponse {
                status,
                rules: vec![],
                error_text: String::new(),
            }),
        )
        .await;
        std::fs::write(
            unknown.board.with_extension("kicad_dru"),
            "(version 1)\n(rule \"SavedOnly\" (constraint clearance (min 9mm)))\n",
        )
        .unwrap();
        let (is_error, body) = unknown.call("list_custom_rules", json!({})).await;
        assert!(is_error, "{status}: {body:#}");
        assert_eq!(body["error"]["kind"], "handler_error", "{status}: {body:#}");
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap_or("")
                .contains(expected_reason),
            "{status}: {body:#}"
        );
    }
}

#[tokio::test]
async fn get_design_rules_maps_absent_distances_to_null_and_empty_rules_to_error() {
    let setup = Setup::new(
        KICAD_11_VERSION,
        MockReply::BoardRules(Some(MinimumConstraints::default())),
    )
    .await;
    let (is_error, body) = setup.call("get_design_rules", json!({})).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["rules"]["min_clearance"], json!(null));
    assert_eq!(body["rules"]["min_text_thickness"], json!(null));
    assert_eq!(body["sources"], json!({ "rules": "ipc" }));

    // BoardDesignRulesResponse with rules: None is refused, never falls back.
    let dir = tempfile::tempdir().unwrap();
    let board = fixture_project(dir.path());
    let mock = spawn_kicad_holding_board_with_reply_override(
        &board,
        Vec::new(),
        |_| None,
        |command| {
            let short = command.type_url.rsplit('.').next().unwrap_or("");
            (short == "GetBoardDesignRules").then(|| {
                pack_any(
                    &kiapi::board::commands::BoardDesignRulesResponse {
                        rules: None,
                        ..Default::default()
                    },
                    "kiapi.board.commands.BoardDesignRulesResponse",
                )
            })
        },
    );
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ipc_address: mock.address().to_owned(),
        ..Default::default()
    })
    .await
    .unwrap();
    let result = served_call(&handler, "get_design_rules", json!({ "board": board })).await;
    let body = result_json(&result);
    assert!(result.is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");
}

#[tokio::test]
async fn list_custom_rules_handles_kicad10_unimplemented_and_absent_dru_fallback() {
    let kicad10 = Setup::new(
        KICAD_10_VERSION,
        MockReply::Status(ApiStatusCode::AsUnimplemented, "not implemented"),
    )
    .await;
    // No .kicad_dru on disk.
    let (is_error, auto) = kicad10
        .call("list_custom_rules", json!({ "board_source": "auto" }))
        .await;
    assert!(!is_error, "{auto:#}");
    assert_eq!(auto["exists"], false);
    assert_eq!(auto["sources"]["rules"], "unavailable");
    assert_eq!(
        auto["source_evidence"]["reason"],
        "live_capability_unsupported"
    );
    assert!(
        auto["source_evidence"]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("file path was checked"),
        "{auto:#}"
    );
    let (is_error, live) = kicad10
        .call("list_custom_rules", json!({ "board_source": "live" }))
        .await;
    assert!(is_error, "{live:#}");
    assert_eq!(live["error"]["kind"], "unsupported_capability");
    assert_eq!(live["error"]["capability"], "live_custom_rules");
}

#[tokio::test]
async fn list_custom_rules_handles_kicad10_busy_lost_and_invalid_source() {
    let mut kicad10 = Setup::new(
        KICAD_10_VERSION,
        MockReply::Status(ApiStatusCode::AsUnhandled, "unknown command"),
    )
    .await;
    std::fs::write(
        kicad10.board.with_extension("kicad_dru"),
        "(version 1)\n(rule \"HV\" (constraint clearance (min 0.5mm)))\n",
    )
    .unwrap();

    let (is_error, live) = kicad10
        .call("list_custom_rules", json!({ "board_source": "live" }))
        .await;
    assert!(is_error, "{live:#}");
    assert_eq!(live["error"]["kind"], "unsupported_capability", "{live:#}");
    assert_eq!(live["error"]["capability"], "live_custom_rules");
    assert_eq!(live["error"]["kicad_version"], KICAD_10_VERSION);

    let (is_error, auto) = kicad10
        .call("list_custom_rules", json!({ "board_source": "auto" }))
        .await;
    assert!(!is_error, "{auto:#}");
    assert_eq!(auto["rules"][0]["name"], "HV");
    assert_eq!(auto["sources"]["rules"], "custom_rules_file");
    assert_eq!(
        auto["source_evidence"]["reason"],
        "live_capability_unsupported"
    );
    assert_eq!(
        auto["source_evidence"]["excludes_unsaved_editor_state"],
        true
    );

    kicad10._mock.take();
    let (is_error, lost) = kicad10.call("list_custom_rules", json!({})).await;
    assert!(is_error, "{lost:#}");
    assert_eq!(lost["error"]["kind"], "unsafe_file_fallback", "{lost:#}");

    let (is_error, bad) = kicad10
        .call("list_custom_rules", json!({ "board_source": 123 }))
        .await;
    assert!(is_error, "{bad:#}");
    assert_eq!(bad["error"]["kind"], "invalid_argument", "{bad:#}");

    let busy = Setup::new(
        KICAD_11_VERSION,
        MockReply::Status(ApiStatusCode::AsBusy, "busy"),
    )
    .await;
    let (is_error, body) = busy.call("list_custom_rules", json!({})).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");
}

#[tokio::test]
async fn get_design_rules_discloses_project_lock_when_board_not_open_in_kicad() {
    let dir = tempfile::tempdir().unwrap();
    let board = fixture_project(dir.path());
    let other_board = dir.path().join("other.kicad_pcb");
    std::fs::copy(&board, &other_board).unwrap();
    let _mock =
        spawn_kicad_holding_board_with_reply_override(&other_board, Vec::new(), |_| None, |_| None);
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ipc_address: _mock.address().to_owned(),
        ..Default::default()
    })
    .await
    .unwrap();

    // Without a .kicad_pro lock, bare board_not_open_in_kicad stands.
    let result = served_call(
        &handler,
        "get_design_rules",
        json!({ "board": board, "board_source": "auto" }),
    )
    .await;
    let body = result_json(&result);
    assert!(!result.is_error, "{body:#}");
    assert_eq!(body["sources"]["rules"], "project_file");
    assert_eq!(body["source_evidence"]["board_state"], "project_file");
    assert_eq!(body["source_evidence"]["reason"], "board_not_open_in_kicad");
    assert_eq!(
        body["source_evidence"]["excludes_unsaved_editor_state"],
        true
    );

    // With a sibling .kicad_pro lock, Eeschema may hold the project.
    let pro_lock =
        copperpour_sexp::writer::kicad_project_lock_path(&board.with_extension("kicad_pro"))
            .unwrap();
    std::fs::write(&pro_lock, "locked").unwrap();
    let result = served_call(
        &handler,
        "get_design_rules",
        json!({ "board": board, "board_source": "auto" }),
    )
    .await;
    let body = result_json(&result);
    assert!(!result.is_error, "{body:#}");
    assert_eq!(body["sources"]["rules"], "project_file");
    assert_eq!(body["source_evidence"]["board_state"], "project_file");
    assert_eq!(
        body["source_evidence"]["reason"],
        "board_not_open_in_kicad_with_editor_lock"
    );
    assert_eq!(
        body["source_evidence"]["excludes_unsaved_editor_state"],
        true
    );
    let detail = body["source_evidence"]["detail"].as_str().unwrap();
    assert!(detail.contains("sibling lock"), "{body:#}");
    assert!(!detail.contains("holds no unsaved state"), "{body:#}");
}
