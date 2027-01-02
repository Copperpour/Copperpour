//! DRC and its exclusions over KiCad 11's API (#33), against a mock KiCad.

use copperpour_ipc::KiCadIpcClient;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi;
use prost::Message;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::mock_kicad::{MockKicad, doc_for, ok_response, reply_with, spawn_mock};

const LIMIT: Duration = Duration::from_secs(20);

/// A mock KiCad that answers each request with what `respond` makes of the
/// command's short name and payload, and the names in the order received.
fn kicad(
    respond: impl Fn(&str, &[u8]) -> kiapi::common::ApiResponse + Send + 'static,
) -> (MockKicad, Arc<Mutex<Vec<String>>>) {
    let received = Arc::new(Mutex::new(Vec::new()));
    let commands = Arc::clone(&received);
    let mock = spawn_mock(move |request| {
        let command = request.message.unwrap();
        let name = command.type_url.rsplit('.').next().unwrap().to_owned();
        commands.lock().unwrap().push(name.clone());
        Some(respond(&name, &command.value))
    });
    (mock, received)
}

fn library_command(code: kiapi::common::types::library_command_status::Code) -> prost_types::Any {
    pack_any(
        &kiapi::common::types::LibraryCommandStatus {
            code: code as i32,
            error_message: Some("the table is broken".into()),
        },
        "kiapi.common.types.LibraryCommandStatus",
    )
}

/// KiCad lists a library whose load has not started as invalid (11.0.0-rc1,
/// `LIBRARY_MANAGER_ADAPTER::GetLibraryStatuses`), so the wait goes on until
/// each is loaded or failed.
#[test]
fn footprint_libraries_are_waited_for_until_each_is_loaded_or_failed() {
    use kiapi::common::types::{LibraryLoadStatus, LibraryStatusEntry, LibraryType};
    let answers = Mutex::new(
        vec![
            [LibraryLoadStatus::LlsInvalid, LibraryLoadStatus::LlsInvalid],
            [LibraryLoadStatus::LlsLoaded, LibraryLoadStatus::LlsLoading],
            [LibraryLoadStatus::LlsLoaded, LibraryLoadStatus::LlsError],
        ]
        .into_iter(),
    );
    let (mock, received) = kicad(move |name, value| match name {
        "LoadAllLibraries" => {
            let command = kiapi::common::commands::LoadAllLibraries::decode(value).unwrap();
            assert_eq!(command.r#type, [LibraryType::LtFootprint as i32]);
            reply_with(library_command(
                kiapi::common::types::library_command_status::Code::LcsOk,
            ))
        }
        "GetLibraryStatuses" => {
            let command = kiapi::common::commands::GetLibraryStatuses::decode(value).unwrap();
            assert_eq!(command.types, [LibraryType::LtFootprint as i32]);
            // KiCad refuses a query that names no scope.
            assert_eq!(
                command.scope(),
                kiapi::common::types::LibraryTableScope::LtsBoth
            );
            let libraries = answers.lock().unwrap().next().unwrap();
            reply_with(pack_any(
                &kiapi::common::commands::LibraryStatusResponse {
                    libraries: libraries
                        .map(|status| LibraryStatusEntry {
                            status: status as i32,
                            ..Default::default()
                        })
                        .to_vec(),
                },
                "kiapi.common.commands.LibraryStatusResponse",
            ))
        }
        other => panic!("unexpected {other}"),
    });
    KiCadIpcClient::new(&mock.url)
        .load_footprint_libraries(LIMIT)
        .unwrap();
    assert_eq!(received.lock().unwrap().len(), 4);
}

#[test]
fn a_library_load_that_does_not_start_or_does_not_end_is_an_error() {
    use kiapi::common::types::library_command_status::Code;
    for (code, limit, expected) in [
        (Code::LcsError, LIMIT, "LCS_ERROR the table is broken"),
        (Code::LcsOk, Duration::ZERO, "library 'Slow_Lib' after 0ns"),
    ] {
        let (mock, _) = kicad(move |name, _| {
            reply_with(match name {
                "LoadAllLibraries" => library_command(code),
                _ => pack_any(
                    &kiapi::common::commands::LibraryStatusResponse {
                        libraries: vec![kiapi::common::types::LibraryStatusEntry {
                            entry: Some(kiapi::common::types::LibraryTableEntry {
                                nickname: "Slow_Lib".into(),
                                ..Default::default()
                            }),
                            status: kiapi::common::types::LibraryLoadStatus::LlsLoading as i32,
                            ..Default::default()
                        }],
                    },
                    "kiapi.common.commands.LibraryStatusResponse",
                ),
            })
        });
        let error = KiCadIpcClient::new(&mock.url)
            .load_footprint_libraries(limit)
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

/// A mock KiCad whose DRC task goes through `states` and finds one violation.
fn kicad_running_drc(
    states: Vec<kiapi::common::tasks::TaskState>,
) -> (MockKicad, Arc<Mutex<Vec<String>>>) {
    let states = Mutex::new(states.into_iter());
    let token = || {
        Some(kiapi::common::tasks::TaskToken {
            value: "task-1".into(),
        })
    };
    kicad(move |name, value| {
        reply_with(match name {
            "StartDrcTask" => {
                let task = kiapi::board::tasks::StartDrcTask::decode(value).unwrap();
                assert_eq!(task.board, Some(doc_for("test.kicad_pcb")));
                assert!(task.test_schematic_parity);
                assert!(!task.report_all_track_errors && !task.require_zones_filled);
                pack_any(
                    &kiapi::common::tasks::StartTaskResponse { token: token() },
                    "kiapi.common.tasks.StartTaskResponse",
                )
            }
            "GetTaskStatus" => {
                let query = kiapi::common::tasks::GetTaskStatus::decode(value).unwrap();
                assert_eq!(query.token, token());
                pack_any(
                    &kiapi::common::tasks::TaskStatusResponse {
                        state: states.lock().unwrap().next().unwrap() as i32,
                        error_message: "no schematic".into(),
                    },
                    "kiapi.common.tasks.TaskStatusResponse",
                )
            }
            "GetDrcTaskResult" => {
                let query = kiapi::board::tasks::GetDrcTaskResult::decode(value).unwrap();
                assert_eq!(query.token, token());
                pack_any(
                    &kiapi::board::tasks::DrcTaskResult {
                        violations: vec![Default::default()],
                        ..Default::default()
                    },
                    "kiapi.board.tasks.DrcTaskResult",
                )
            }
            other => panic!("unexpected {other}"),
        })
    })
}

#[test]
fn a_drc_result_is_read_once_its_task_completes() {
    use kiapi::common::tasks::TaskState::{TsCompleted, TsRunning};
    let (mock, received) = kicad_running_drc(vec![TsRunning, TsCompleted]);
    let result = KiCadIpcClient::new(&mock.url)
        .run_drc_in(doc_for("test.kicad_pcb"), true, LIMIT)
        .unwrap();
    assert_eq!(result.violations.len(), 1);
    assert_eq!(
        *received.lock().unwrap(),
        [
            "StartDrcTask",
            "GetTaskStatus",
            "GetTaskStatus",
            "GetDrcTaskResult"
        ]
    );
}

#[test]
fn a_drc_task_that_fails_gives_kicads_reason_and_no_result() {
    let (mock, received) = kicad_running_drc(vec![kiapi::common::tasks::TaskState::TsFailed]);
    let error = KiCadIpcClient::new(&mock.url)
        .run_drc_in(doc_for("test.kicad_pcb"), true, LIMIT)
        .unwrap_err();
    let ended = error
        .downcast_ref::<copperpour_ipc::client::CheckTaskEnded>()
        .unwrap();
    assert_eq!(ended.message, "no schematic");
    assert_eq!(*received.lock().unwrap(), ["StartDrcTask", "GetTaskStatus"]);
}

/// Whether KiCad answers that it still runs or, as a headless server, does not
/// answer before the check is over.
#[test]
fn a_drc_that_outlasts_its_limit_is_an_error() {
    use kiapi::common::tasks::TaskState::TsRunning;
    let (running, received) = kicad_running_drc(vec![TsRunning; 50]);
    let silent = spawn_mock(|request| {
        let command = request.message.unwrap();
        command.type_url.ends_with("StartDrcTask").then(|| {
            reply_with(pack_any(
                &kiapi::common::tasks::StartTaskResponse::default(),
                "kiapi.common.tasks.StartTaskResponse",
            ))
        })
    });
    for url in [&running.url, &silent.url] {
        let error = KiCadIpcClient::new(url)
            .run_drc_in(doc_for("test.kicad_pcb"), true, Duration::from_millis(250))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "KiCad's DRC had not finished after 250ms"
        );
    }
    let looks = received.lock().unwrap().len();
    assert!(looks < 10, "asked {looks} times");
}

#[test]
fn the_exclusions_passed_are_the_only_ones_sent() {
    let exclusion = kiapi::board::DrcExclusion {
        marker: Some(kiapi::board::DrcMarker {
            error_type: kiapi::board::DrcErrorType::DrcetClearance as i32,
            ..Default::default()
        }),
        comment: "accepted".into(),
    };
    let expected = exclusion.clone();
    let (mock, received) = kicad(move |_, value| {
        let command = kiapi::board::commands::SetBoardDesignRules::decode(value).unwrap();
        assert_eq!(command.board, Some(doc_for("test.kicad_pcb")));
        assert_eq!(
            command.rules,
            Some(kiapi::board::BoardDesignRules {
                exclusions: vec![expected.clone()],
                ..Default::default()
            })
        );
        ok_response()
    });
    KiCadIpcClient::new(&mock.url)
        .replace_drc_exclusions_in(doc_for("test.kicad_pcb"), vec![exclusion])
        .unwrap();
    assert_eq!(*received.lock().unwrap(), ["SetBoardDesignRules"]);
}

/// The rules are read from the board named, and a reply without them is an
/// error rather than a board whose every setting is zero.
#[test]
fn the_design_rules_of_the_named_board_are_read() {
    let rules = kiapi::board::BoardDesignRules {
        severities: vec![kiapi::board::DrcSeveritySetting {
            rule_type: kiapi::board::DrcErrorType::DrcetClearance as i32,
            severity: kiapi::common::types::RuleSeverity::RsIgnore as i32,
        }],
        ..Default::default()
    };
    for rules in [Some(rules), None] {
        let held = rules.clone();
        let (mock, _) = kicad(move |name, value| {
            assert_eq!(name, "GetBoardDesignRules");
            let command = kiapi::board::commands::GetBoardDesignRules::decode(value).unwrap();
            assert_eq!(command.board, Some(doc_for("test.kicad_pcb")));
            reply_with(pack_any(
                &kiapi::board::commands::BoardDesignRulesResponse {
                    rules: held.clone(),
                    ..Default::default()
                },
                "kiapi.board.commands.BoardDesignRulesResponse",
            ))
        });
        let read =
            KiCadIpcClient::new(&mock.url).get_board_design_rules_in(doc_for("test.kicad_pcb"));
        assert_eq!(read.ok(), rules);
    }
}

/// Custom design rules are read from the named board and preserve KiCad's
/// status, parsed rules and error text.
#[test]
fn the_custom_design_rules_of_the_named_board_are_read() {
    let expected = kiapi::board::commands::CustomRulesResponse {
        status: kiapi::board::commands::CustomRulesStatus::CrsValid as i32,
        rules: vec![kiapi::board::CustomRule {
            name: "HV".into(),
            condition: "A.NetName == 'HV'".into(),
            severity: kiapi::common::types::RuleSeverity::RsError as i32,
            constraints: vec![kiapi::board::CustomRuleConstraint {
                r#type: kiapi::board::CustomRuleConstraintType::CrctClearance as i32,
                value: Some(kiapi::board::custom_rule_constraint::Value::Numeric(
                    kiapi::common::types::MinOptMax {
                        min: Some(500_000),
                        opt: None,
                        max: None,
                    },
                )),
                ..Default::default()
            }],
            comments: Some("high voltage".into()),
            layer_condition: Some(kiapi::board::custom_rule::LayerCondition::SingleLayer(
                kiapi::board::types::BoardLayer::BlFCu as i32,
            )),
        }],
        error_text: String::new(),
    };
    let held = expected.clone();
    let (mock, received) = kicad(move |name, value| {
        assert_eq!(name, "GetCustomDesignRules");
        let command = kiapi::board::commands::GetCustomDesignRules::decode(value).unwrap();
        assert_eq!(command.board, Some(doc_for("test.kicad_pcb")));
        reply_with(pack_any(&held, "kiapi.board.commands.CustomRulesResponse"))
    });
    let read = KiCadIpcClient::new(&mock.url)
        .get_custom_design_rules_in(doc_for("test.kicad_pcb"))
        .unwrap();
    assert_eq!(read, expected);
    assert_eq!(*received.lock().unwrap(), ["GetCustomDesignRules"]);

    // CRS_INVALID preserves error_text rather than dropping it.
    let invalid = kiapi::board::commands::CustomRulesResponse {
        status: kiapi::board::commands::CustomRulesStatus::CrsInvalid as i32,
        rules: vec![],
        error_text: "Syntax error on line 2".into(),
    };
    let held_invalid = invalid.clone();
    let (mock, _) = kicad(move |_, _| {
        reply_with(pack_any(
            &held_invalid,
            "kiapi.board.commands.CustomRulesResponse",
        ))
    });
    let read = KiCadIpcClient::new(&mock.url)
        .get_custom_design_rules_in(doc_for("test.kicad_pcb"))
        .unwrap();
    assert_eq!(read, invalid);
}

/// Writing design rules sends the exact board and payload (including repeated
/// severities/exclusions and `None` optional sub-messages), and a reply
/// without rules is an error rather than an empty struct.
#[test]
fn the_design_rules_of_the_named_board_are_written() {
    let payload = kiapi::board::BoardDesignRules {
        constraints: Some(kiapi::board::MinimumConstraints {
            min_clearance: Some(kiapi::common::types::Distance { value_nm: 250_000 }),
            ..Default::default()
        }),
        predefined_sizes: None,
        solder_mask_paste: None,
        teardrops: None,
        via_protection: None,
        severities: vec![kiapi::board::DrcSeveritySetting {
            rule_type: kiapi::board::DrcErrorType::DrcetClearance as i32,
            severity: kiapi::common::types::RuleSeverity::RsWarning as i32,
        }],
        exclusions: vec![kiapi::board::DrcExclusion {
            marker: Some(kiapi::board::DrcMarker {
                error_type: kiapi::board::DrcErrorType::DrcetTrackWidth as i32,
                ..Default::default()
            }),
            comment: "kept".into(),
        }],
    };
    for reply_rules in [Some(payload.clone()), None] {
        let expected_sent = payload.clone();
        let held = reply_rules.clone();
        let (mock, received) = kicad(move |name, value| {
            assert_eq!(name, "SetBoardDesignRules");
            let command = kiapi::board::commands::SetBoardDesignRules::decode(value).unwrap();
            assert_eq!(command.board, Some(doc_for("test.kicad_pcb")));
            assert_eq!(command.rules, Some(expected_sent.clone()));
            reply_with(pack_any(
                &kiapi::board::commands::BoardDesignRulesResponse {
                    rules: held.clone(),
                    ..Default::default()
                },
                "kiapi.board.commands.BoardDesignRulesResponse",
            ))
        });
        let written = KiCadIpcClient::new(&mock.url)
            .set_board_design_rules_in(doc_for("test.kicad_pcb"), payload.clone());
        assert_eq!(written.ok(), reply_rules);
        assert_eq!(*received.lock().unwrap(), ["SetBoardDesignRules"]);
    }
}
