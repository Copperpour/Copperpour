//! Typed refusals for the expected failures of a `kicad-cli` run: an input
//! file that cannot be opened or loaded, an output path that cannot be
//! written, a missing `kicad-cli`, and a `kicad-cli` that exited 0 without
//! creating the requested temporary report. Every function returns `None` for
//! a failure it does not explain, so that one stays reportable.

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

    /// The refusal for a `kicad-cli` that is missing, exited 0 without creating
    /// its temporary report, or could not load the file. Matches only the
    /// top-level failure: a caller can wrap it in an error that has to stay
    /// reportable.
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
        if let Some(missing) = error.downcast_ref::<cli::CliReportMissingError>() {
            let temp_env = if cfg!(windows) { "TMP/TEMP" } else { "TMPDIR" };
            return Some(self.plan_blocked(format!(
                "kicad-cli (configured as '{kicad_cli}') exited 0 without creating the temporary \
                 {} report at {} ({}). No output was written. KiCad 10's JSON report writer can \
                 exit 0 silently when it cannot write to the temporary directory (for example \
                 when kicad-cli runs in a sandbox with a private temp directory such as Flatpak, \
                 Snap or a container). Point {temp_env} at a directory shared with and writable \
                 by kicad-cli, or configure kicad_cli to a non-sandboxed KiCad 10 installation, \
                 then retry.",
                missing.check,
                missing.path.display(),
                missing.diagnostics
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
            | ErrorKind::IsADirectory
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
    } else if error.kind() == ErrorKind::IsADirectory {
        "Choose a file path, not a directory."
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

/// Creates the folder of `output` if missing, and a file in it that is removed
/// at once: permission bits do not show a read-only mount or a Windows ACL.
pub fn prepare_output_folder(output: &Path) -> std::io::Result<()> {
    let folder = copperpour_sexp::writer::parent_directory(output);
    std::fs::create_dir_all(folder)?;
    tempfile::NamedTempFile::with_prefix_in(".copperpour-", folder)?.close()
}

/// The refusal for an `output` whose folder takes no file, for a tool to make
/// before it changes the open board. `nothing_done` says so to the caller. Any
/// other failure, such as a full disk, stays an error.
pub fn output_folder_refusal(
    field: &str,
    output: &Path,
    nothing_done: &str,
) -> anyhow::Result<Option<CallToolResult>> {
    let Err(error) = prepare_output_folder(output) else {
        return Ok(None);
    };
    let reason = format!("cannot write '{}': {error}", output.display());
    if is_path_fault(&error) {
        let reason = format!("{reason}. {WRITABLE} {nothing_done}");
        Ok(Some(invalid_arg(field, reason)))
    } else {
        Err(anyhow::anyhow!(reason))
    }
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

    #[cfg(unix)]
    #[test]
    fn is_a_directory_raw_os_error_blames_the_output() {
        let output = Path::new("report.json");
        // EISDIR on Linux/macOS/BSD is 21.
        let is_dir = Error::from_raw_os_error(21);
        assert_eq!(is_dir.kind(), ErrorKind::IsADirectory);
        let reason = output_io_reason(output, &is_dir).expect("EISDIR must blame output");
        assert!(reason.contains("cannot write 'report.json'"), "{reason}");
        assert!(
            reason.contains("Choose a file path, not a directory."),
            "{reason}"
        );

        let synthetic = Error::new(ErrorKind::IsADirectory, "synthetic");
        assert!(output_io_reason(output, &synthetic).is_none());
    }

    #[test]
    fn the_output_folder_check_leaves_the_folder_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let output = folder.path().join("report.json");
        std::fs::write(&output, "old report").unwrap();
        assert!(
            output_folder_refusal("output", &output, "")
                .unwrap()
                .is_none()
        );
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "old report");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn another_failure_of_the_output_folder_check_stays_an_error() {
        let folder = tempfile::tempdir().unwrap();
        // A link to itself cannot be followed.
        let link = folder.path().join("loop");
        std::os::unix::fs::symlink(&link, &link).unwrap();
        let output = link.join("new").join("report.json");
        let error = output_folder_refusal("output", &output, "").unwrap_err();
        assert!(error.to_string().starts_with("cannot write"), "{error}");
    }

    #[test]
    fn missing_report_maps_only_at_the_top_level() {
        let input = CliInput {
            path: Path::new("sheet.kicad_sch"),
            field: "schematic",
            operation: "run_erc",
        };
        let error: anyhow::Error = cli::CliReportMissingError {
            check: "ERC",
            path: std::path::PathBuf::from("/tmp/erc-report.json"),
            diagnostics: "stdout:\nFound 0 violations".into(),
        }
        .into();

        let refusal = input
            .cli_refusal(error.as_ref(), "/usr/bin/kicad-cli")
            .expect("top-level CliReportMissingError must be refused");
        let body = crate::test_support::result_json(&refusal);
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], "run_erc", "{body}");
        let message = body["message"].as_str().unwrap();
        for expected in [
            "/usr/bin/kicad-cli",
            "ERC",
            "/tmp/erc-report.json",
            "Found 0 violations",
            "No output was written.",
            if cfg!(windows) { "TMP/TEMP" } else { "TMPDIR" },
        ] {
            assert!(message.contains(expected), "{message}");
        }

        let wrapped = error.context("also failed to clean up the temporary ERC report");
        assert!(
            input
                .cli_refusal(wrapped.as_ref(), "/usr/bin/kicad-cli")
                .is_none(),
            "wrapped CliReportMissingError must stay reportable"
        );
    }
}
