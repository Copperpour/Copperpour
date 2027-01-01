//! Lock policy for explicit footprint mutations (#2168).

use crate::mcp::protocol::CallToolResult;
use copperpour_ipc::{PreflightCause, PreflightRefusal};
use std::collections::HashSet;

pub(super) const INCLUDE_LOCKED_DESCRIPTION: &str =
    "Allow modifying locked footprints while keeping them locked. Default false.";

/// Other placement planners use the same geometry helpers and own their
/// lock policy. Only explicit footprint tools opt into this refusal.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::tools) enum FootprintLocks {
    #[default]
    Include,
    Refuse(&'static str),
}

impl FootprintLocks {
    pub(super) fn from_args(
        args: &serde_json::Value,
        tool: &'static str,
    ) -> Result<Self, CallToolResult> {
        Ok(if crate::tools::opt_bool(args, "include_locked")? {
            Self::Include
        } else {
            Self::Refuse(tool)
        })
    }

    /// Name every locked target once, in request order. An unreferenced
    /// footprint selected for a flip is identified by its KIID.
    pub(in crate::tools) fn check<'a>(
        self,
        targets: impl IntoIterator<Item = (&'a str, bool)>,
    ) -> Result<(), PreflightRefusal> {
        if matches!(self, Self::Include) {
            return Ok(());
        }
        let mut seen = HashSet::new();
        let references: Vec<_> = targets
            .into_iter()
            .filter(|&(label, locked)| locked && seen.insert(label))
            .map(|(label, _)| label.to_owned())
            .collect();
        let subject = match references.as_slice() {
            [] => return Ok(()),
            [one] => format!("Footprint '{one}' is locked"),
            many => format!("Footprints {} are locked", many.join(", ")),
        };
        Err(PreflightRefusal::new(
            PreflightCause::LockedFootprints { references },
            format!(
                "{subject}. Pass include_locked: true to proceed or unlock the target in KiCad first"
            ),
        ))
    }
}
