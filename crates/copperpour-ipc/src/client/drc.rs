//! DRC, its settings and its exclusions over KiCad 11's API: on the board open
//! in the PCB Editor (#1896), or on one that a headless `kicad-cli api-server`
//! holds (#33).

use super::*;
use kiapi::common::tasks::TaskState;
use kiapi::common::types::DocumentSpecifier;
use std::time::{Duration, Instant};

/// How long to wait before asking again after a load or a task still running.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// KiCad ended a DRC or ERC without a result, for the reason in `message`.
#[derive(Debug, thiserror::Error)]
#[error("KiCad's {check} ended with {}: {message}", .state.as_str_name())]
pub struct CheckTaskEnded {
    pub check: &'static str,
    pub state: TaskState,
    pub message: String,
}

/// KiCad accepted a DRC or ERC and had not finished it within the limit.
#[derive(Debug, thiserror::Error)]
#[error("KiCad's {check} had not finished after {limit:?}")]
pub struct CheckUnfinished {
    pub check: &'static str,
    pub limit: Duration,
}

impl KiCadIpcClient {
    /// Load every footprint library in the library tables, and wait for them.
    ///
    /// `kicad-cli pcb drc` does so before its DRC. A headless server does not,
    /// and its DRC then reports the library of every footprint as not enabled
    /// (11.0.0-rc1, `DRC_TEST_PROVIDER_LIBRARY_PARITY::Run`).
    pub fn load_footprint_libraries(&self, timeout: Duration) -> Result<()> {
        use kiapi::common::types::{
            LibraryCommandStatus, LibraryLoadStatus, LibraryTableScope, LibraryType,
            library_command_status::Code,
        };

        let deadline = Instant::now() + timeout;
        let response = self.send_command(
            &kiapi::common::commands::LoadAllLibraries {
                r#type: vec![LibraryType::LtFootprint as i32],
            },
            "kiapi.common.commands.LoadAllLibraries",
        )?;
        let started: LibraryCommandStatus = unpack_required(response, "LoadAllLibraries")?;
        anyhow::ensure!(
            started.code() == Code::LcsOk,
            "KiCad did not load the footprint libraries: {} {}",
            started.code().as_str_name(),
            started.error_message()
        );
        loop {
            let response = self.send_command(
                &kiapi::common::commands::GetLibraryStatuses {
                    types: vec![LibraryType::LtFootprint as i32],
                    scope: LibraryTableScope::LtsBoth as i32,
                },
                "kiapi.common.commands.GetLibraryStatuses",
            )?;
            let statuses: kiapi::common::commands::LibraryStatusResponse =
                unpack_required(response, "GetLibraryStatuses")?;
            // KiCad calls a library whose load has not started yet invalid, so
            // only these two are an end.
            let pending = statuses.libraries.iter().find(|library| {
                !matches!(
                    library.status(),
                    LibraryLoadStatus::LlsLoaded | LibraryLoadStatus::LlsError
                )
            });
            let Some(pending) = pending else {
                return Ok(());
            };
            anyhow::ensure!(
                Instant::now() < deadline,
                "KiCad had not loaded the footprint library '{}' after {timeout:?}",
                pending.entry.as_ref().map_or("", |entry| &entry.nickname)
            );
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// Run KiCad's DRC on `board` and return its result, excluded findings
    /// included. It checks the zone fills as they are.
    pub fn run_drc_in(
        &self,
        board: DocumentSpecifier,
        test_schematic_parity: bool,
        timeout: Duration,
    ) -> Result<kiapi::board::tasks::DrcTaskResult> {
        let deadline = Instant::now() + timeout;
        let started = self.send_command(
            &kiapi::board::tasks::StartDrcTask {
                board: Some(board),
                report_all_track_errors: false,
                test_schematic_parity,
                require_zones_filled: false,
            },
            "kiapi.board.tasks.StartDrcTask",
        )?;
        let token = self.finish_check(started, "DRC", timeout, deadline)?;
        let response = self.send_command(
            &kiapi::board::tasks::GetDrcTaskResult { token },
            "kiapi.board.tasks.GetDrcTaskResult",
        )?;
        unpack_required(response, "GetDrcTaskResult")
    }

    /// Wait for the DRC or ERC that `response` says KiCad started.
    ///
    /// A headless server runs the check on the thread that answers requests,
    /// so the first look at the task is answered only when the check is over.
    pub(super) fn finish_check(
        &self,
        response: Option<prost_types::Any>,
        check: &'static str,
        timeout: Duration,
        deadline: Instant,
    ) -> Result<Option<kiapi::common::tasks::TaskToken>> {
        use kiapi::common::tasks::{GetTaskStatus, StartTaskResponse, TaskStatusResponse};

        let started: StartTaskResponse = unpack_required(response, "StartTask")?;
        loop {
            let look = self.send_command_with_deadline(
                &GetTaskStatus {
                    token: started.token.clone(),
                },
                "kiapi.common.tasks.GetTaskStatus",
                timeout,
                Some(deadline),
            );
            // NNG counts whole milliseconds, so a look that runs into the
            // limit can fail just before it.
            let expired = Instant::now() + POLL_INTERVAL >= deadline;
            if look.is_err() && expired {
                return Err(CheckUnfinished {
                    check,
                    limit: timeout,
                }
                .into());
            }
            let status: TaskStatusResponse = unpack_required(look?, "GetTaskStatus")?;
            match status.state() {
                TaskState::TsCompleted => return Ok(started.token),
                TaskState::TsRunning => std::thread::sleep(POLL_INTERVAL),
                state => {
                    return Err(CheckTaskEnded {
                        check,
                        state,
                        message: status.error_message,
                    }
                    .into());
                }
            }
        }
    }

    /// The design rules of the board KiCad holds, unsaved changes included.
    pub fn get_board_design_rules_in(
        &self,
        board: DocumentSpecifier,
    ) -> Result<kiapi::board::BoardDesignRules> {
        let response = self.send_command(
            &kiapi::board::commands::GetBoardDesignRules { board: Some(board) },
            "kiapi.board.commands.GetBoardDesignRules",
        )?;
        let response: kiapi::board::commands::BoardDesignRulesResponse =
            unpack_required(response, "GetBoardDesignRules")?;
        response
            .rules
            .context("KiCad's GetBoardDesignRules reply holds no rules")
    }

    /// Update the design rules of the board KiCad holds, returning the rules
    /// KiCad reports back.
    ///
    /// `SetBoardDesignRules` leaves optional sub-messages (`constraints`,
    /// `predefined_sizes`, `solder_mask_paste`, `teardrops`, `via_protection`)
    /// untouched when `None`, but always clears and replaces `severities` and
    /// `exclusions` (`11.0.0-rc1`, `API_HANDLER_PCB::handleSetBoardDesignRules`).
    /// Echo both repeated fields from [`Self::get_board_design_rules_in`] to
    /// preserve them. A severity sent as `DRCET_UNKNOWN` is lost even so: KiCad
    /// files it under code 0, and the check it came from (`via_stitch_overlap`
    /// in `11.0.0-rc1`) goes back to `error`.
    pub fn set_board_design_rules_in(
        &self,
        board: DocumentSpecifier,
        rules: kiapi::board::BoardDesignRules,
    ) -> Result<kiapi::board::BoardDesignRules> {
        let response = self.send_command(
            &kiapi::board::commands::SetBoardDesignRules {
                board: Some(board),
                rules: Some(rules),
            },
            "kiapi.board.commands.SetBoardDesignRules",
        )?;
        let response: kiapi::board::commands::BoardDesignRulesResponse =
            unpack_required(response, "SetBoardDesignRules")?;
        response
            .rules
            .context("KiCad's SetBoardDesignRules reply holds no rules")
    }

    /// The custom design rules KiCad parses for `board`.
    pub fn get_custom_design_rules_in(
        &self,
        board: DocumentSpecifier,
    ) -> Result<kiapi::board::commands::CustomRulesResponse> {
        let response = self.send_command(
            &kiapi::board::commands::GetCustomDesignRules { board: Some(board) },
            "kiapi.board.commands.GetCustomDesignRules",
        )?;
        unpack_required(response, "GetCustomDesignRules")
    }

    /// Make `exclusions` the only DRC exclusions of the board KiCad holds.
    ///
    /// For a session that is thrown away: `SetBoardDesignRules` also replaces
    /// the check severities, here with none, and the next DRC in the same
    /// session brings the exclusions back that this one replaced (11.0.0-rc1,
    /// `API_HANDLER_PCB::handleSetBoardDesignRules`, `DRC_TASK::Run`).
    pub fn replace_drc_exclusions_in(
        &self,
        board: DocumentSpecifier,
        exclusions: Vec<kiapi::board::DrcExclusion>,
    ) -> Result<()> {
        self.send_command(
            &kiapi::board::commands::SetBoardDesignRules {
                board: Some(board),
                rules: Some(kiapi::board::BoardDesignRules {
                    exclusions,
                    ..Default::default()
                }),
            },
            "kiapi.board.commands.SetBoardDesignRules",
        )?;
        Ok(())
    }
}
