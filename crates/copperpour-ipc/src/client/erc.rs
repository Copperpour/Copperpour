//! ERC over KiCad 11's API, on the schematic it has open (#1883).

use super::*;
use std::time::{Duration, Instant};

impl KiCadIpcClient {
    /// Run KiCad's ERC on every sheet of `schematic` and return its result,
    /// excluded findings included.
    pub fn run_erc_in(
        &self,
        schematic: kiapi::common::types::DocumentSpecifier,
        timeout: Duration,
    ) -> Result<kiapi::schematic::tasks::ErcTaskResult> {
        let deadline = Instant::now() + timeout;
        let started = self.send_command(
            &kiapi::schematic::tasks::StartErcTask {
                document: Some(schematic),
            },
            "kiapi.schematic.tasks.StartErcTask",
        )?;
        let token = self.finish_check(started, "ERC", timeout, deadline)?;
        let response = self.send_command(
            &kiapi::schematic::tasks::GetErcTaskResult { token },
            "kiapi.schematic.tasks.GetErcTaskResult",
        )?;
        unpack_required(response, "GetErcTaskResult")
    }
}
