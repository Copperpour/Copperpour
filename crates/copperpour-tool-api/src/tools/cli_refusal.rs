//! Typed refusals for the expected failures of a `kicad-cli` run: an input
//! file that cannot be opened or loaded, an output path that cannot be
//! written, and a missing `kicad-cli`. Every function returns `None` for a
//! failure it does not explain, so that one stays reportable.

use super::{cli, invalid_arg};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use std::io::ErrorKind;
use std::path::Path;

/// The saved file a tool hands to `kicad-cli`.
pub struct CliInput<'a> {
    pub path: &'a Path,
    /// The tool argument that names the file. The messages use it as the
    /// file's name too: `board` or `schematic`.
    pub field: &'a str,
    pub operation: &'a str,
}

impl CliInput<'_> {
    /// Refuse a path that is not a readable regular file, before `kicad-cli`
    /// starts.
    pub fn open_refusal(&self) -> std::io::Result<Option<CallToolResult>> {
        let field = self.field;
        let shown = self.path.display();
        if self.path.as_os_str().is_empty() {
            return Ok(Some(invalid_arg(
                field,
                format!("must name a {field} file"),
            )));
        }
        let check = match std::fs::metadata(self.path) {
            Ok(metadata) if !metadata.is_file() => {
                return Ok(Some(invalid_arg(
                    field,
                    format!("'{shown}' must name a regular file"),
                )));
            }
            Ok(_) => std::fs::File::open(self.path).map(drop),
            Err(error) => Err(error),
        };
        match check {
            Ok(()) => Ok(None),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                let mut label = field.to_owned();
                label[..1].make_ascii_uppercase();
                Ok(Some(CallToolResult::error_kind(
                    ToolErrorKind::file_not_found(self.path),
                    format!("{label} not found: '{shown}': {error}. Check the path and retry."),
                )))
            }
            Err(error) if error.kind() == ErrorKind::InvalidInput => Ok(Some(invalid_arg(
                field,
                format!("cannot open '{shown}': {error}. Check the path and retry."),
            ))),
            Err(error) if error.kind() == ErrorKind::InvalidFilename => Ok(Some(invalid_arg(
                field,
                format!("{error}. Choose a shorter, valid filename and retry."),
            ))),
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                Ok(Some(self.plan_blocked(format!(
                    "Cannot read {field} '{shown}': {error}. Grant read access or choose a \
                     readable copy."
                ))))
            }
            Err(error) => Err(error),
        }
    }

    /// The refusal for a `kicad-cli` that is missing or could not load the
    /// file. Matches only the top-level failure: a caller can wrap it in an
    /// error that has to stay reportable.
    pub fn cli_refusal(
        &self,
        error: &(dyn std::error::Error + 'static),
        kicad_cli: &str,
    ) -> Option<CallToolResult> {
        if let Some(error) = error.downcast_ref::<cli::CliSpawnError>()
            && error.source.kind() == ErrorKind::NotFound
        {
            return Some(self.plan_blocked(format!(
                "kicad-cli was not found (configured as '{kicad_cli}'). No output was written. \
                 Install KiCad 10, or set kicad_cli in the Copperpour configuration to the \
                 full path of kicad-cli, then retry."
            )));
        }
        let exit_error = error.downcast_ref::<cli::CliExitError>()?;
        if exit_error.code != Some(cli::EXIT_INVALID_INPUT_FILE) {
            return None;
        }
        let field = self.field;
        let path = copperpour_sexp::paths::display_path(self.path);
        let reason = exit_error.to_string();
        let message = format!(
            "kicad-cli could not load {field} '{path}' ({reason}). No output was written. \
             Open the {field} in KiCad 10 to see why it does not load, then retry."
        );
        Some(CallToolResult::error_kind(
            ToolErrorKind::MalformedFile { path, reason },
            message,
        ))
    }

    fn plan_blocked(&self, message: String) -> CallToolResult {
        CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: self.operation.into(),
                reasons: vec![message.clone()],
            },
            message,
        )
    }
}

/// Refuse an `output` that cannot name a file of `format` (`PDF`, `SVG`).
pub fn output_name_refusal(output: &Path, format: &str) -> Option<CallToolResult> {
    (output.file_name().is_none() || output.as_os_str().as_encoded_bytes().contains(&0)).then(
        || {
            invalid_arg(
                "output",
                format!("must name a {format} file and must not contain NUL"),
            )
        },
    )
}

const WRITABLE: &str = "Choose an output path in a writable directory.";

/// Whether `error` says that the caller's path cannot be written as given.
fn is_path_fault(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::PermissionDenied
            | ErrorKind::NotADirectory
            | ErrorKind::AlreadyExists
            | ErrorKind::ReadOnlyFilesystem
            | ErrorKind::NotFound
            | ErrorKind::InvalidFilename
    )
}

/// The reason to refuse an `output` that the system would not open or replace.
/// Only the system's own error counts: one that Copperpour put together, as
/// for its lock files, is about another path.
pub fn output_io_reason(output: &Path, error: &std::io::Error) -> Option<String> {
    error.raw_os_error()?;
    let advice = if cli::is_held(error) {
        "Close the program that has the file open, or choose another output path."
    } else if error.kind() == ErrorKind::PermissionDenied {
        "Close any program that has the file open, or choose an output path in a writable directory."
    } else if error.kind() == ErrorKind::InvalidFilename {
        "Choose a shorter, valid filename and retry."
    } else if is_path_fault(error) {
        WRITABLE
    } else {
        return None;
    };
    Some(format!(
        "cannot write '{}': {error}. {advice}",
        output.display()
    ))
}

/// The refusal for a staged export whose `output` could not be written. A file
/// already there is unchanged. `extension` completes the example path.
pub fn output_refusal(error: &anyhow::Error, extension: &str) -> Option<CallToolResult> {
    let reason = if let Some(error) = error.downcast_ref::<cli::OutputNotAFileError>() {
        format!("{error}. Pass a file path such as <directory>/<name>.{extension}.")
    } else if let Some(stage) = error.downcast_ref::<cli::OutputPreparationError>()
        && let Some(io) = error.downcast_ref::<std::io::Error>()
        && is_path_fault(io)
    {
        format!("{stage}. {WRITABLE}")
    } else if let Some(blocked) = error.downcast_ref::<cli::OutputReplaceError>()
        && blocked.is_held_or_denied()
    {
        format!(
            "{blocked}. Close the program that has the file open, or choose another output path."
        )
    } else if let Some(exit_error) = error.downcast_ref::<cli::CliExitError>()
        && exit_error.code == Some(cli::EXIT_INVALID_OUTPUT_CONFLICT)
    {
        format!("{exit_error}. {WRITABLE}")
    } else {
        return None;
    };
    Some(invalid_arg("output", reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Error;

    #[test]
    fn only_a_system_error_about_the_path_blames_the_output() {
        let output = Path::new("report.json");
        let denied = if cfg!(windows) { 5 } else { 13 };
        let disk_full = if cfg!(windows) { 112 } else { 28 };
        let reason = output_io_reason(output, &Error::from_raw_os_error(denied)).unwrap();
        assert!(reason.contains("cannot write 'report.json'"), "{reason}");
        assert!(output_io_reason(output, &Error::from_raw_os_error(disk_full)).is_none());
        // `open_lock_file` rewords its error like this.
        let lock_file = Error::new(ErrorKind::PermissionDenied, "cannot open a lock file");
        assert!(output_io_reason(output, &lock_file).is_none());
    }
}
