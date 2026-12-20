//! `delete_footprint`: remove a footprint from its `.pretty` library, as KiCad's
//! footprint editor does (#1188): `PCB_IO_KICAD_SEXPR::FootprintDelete`
//! (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp`, 10.0.9) refuses a library
//! whose folder is not writable (`FP_CACHE::IsWritable`), and `FP_CACHE::Remove`
//! refuses a name the library does not have, then removes its file with
//! `wxRemoveFile`, which on Windows fails for a read-only file. Neither looks
//! for symbols or boards that still name the footprint. The library's
//! footprints are its `*.kicad_mod` files (`FP_CACHE::Load`), matched as the
//! filesystem matches names: case-sensitively except on Windows.

use super::footprint_rename::{is_pretty, same_ignoring_case};
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{ToolContext, ToolDef, invalid_arg};
use copperpour_sexp::SexpError;
use serde_json::json;
use std::path::{Path, PathBuf};

const OPERATION: &str = "delete_footprint";

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "delete_footprint",
        "Delete a footprint from its .pretty library, as KiCad's footprint editor does: its \
         NAME.kicad_mod file is removed. The name must match exactly, case included. Refuses a \
         library that is not a .pretty directory, a library the system will not remove from \
         (read only), on Windows a read-only footprint file, and a footprint file that \
         changed or went away after it was read. Waits while another rename_footprint or \
         delete_footprint call works on the same library. Only this library changes: \
         symbols whose Footprint field names the footprint, and footprints placed on boards, \
         keep that library id, which no longer resolves, as in KiCad.",
        json!({
            "type": "object",
            "properties": {
                "library_path": {
                    "type": "string",
                    "description": "Path to the .pretty footprint library directory"
                },
                "footprint_name": {
                    "type": "string",
                    "description": "The footprint's name, its file name without .kicad_mod, case included"
                }
            },
            "required": ["library_path", "footprint_name"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_delete_footprint(args, ctx).await }
    )
}

async fn handle_delete_footprint<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let library = super::get_path(args, "library_path")?;
    let name = match super::require_str(args, "footprint_name") {
        Ok(name) => name,
        Err(error) => return Ok(error),
    };
    if !is_pretty(&library) {
        return Ok(invalid_arg("library_path", "it is not a .pretty directory"));
    }
    if !library.is_dir() {
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::file_not_found(&library),
            format!("Footprint library not found: {}", library.display()),
        ));
    }

    // From the listing to the removal, no other rename or delete in this
    // library runs: a rename's new file is not removed before its old one.
    let _library_lock = copperpour_sexp::lock_folder_exclusive(&library)?;
    let files = footprint_files(&library)?;
    let Some((_, path)) = files.iter().find(|(stem, _)| stem == name) else {
        let hint = files
            .iter()
            .find(|(stem, _)| same_ignoring_case(stem, name))
            .map(|(found, _)| format!(" '{found}' differs only in case."))
            .unwrap_or_default();
        return Ok(invalid_arg(
            "footprint_name",
            format!("no footprint '{name}' in the library.{hint}"),
        ));
    };

    // Rust's `remove_file` deletes a read-only file on Windows, where KiCad's
    // `wxRemoveFile` fails, so that case is refused before the removal.
    if cfg!(windows)
        && std::fs::metadata(path).is_ok_and(|metadata| metadata.permissions().readonly())
    {
        return Ok(read_only(&library, name));
    }

    let source = match read_footprint(path)? {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    match copperpour_sexp::remove_if_unchanged(path, &source) {
        Ok(()) => {}
        // Saved, or removed by another program, after it was read.
        Err(SexpError::Conflict { path }) => {
            return Ok(super::revision_conflict_result(&path, OPERATION));
        }
        Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(super::revision_conflict_result(path, OPERATION));
        }
        // A folder the system will not remove from, which KiCad refuses as a
        // library that is not writable.
        Err(SexpError::Io(error)) if refused_as_read_only(&error) && path.exists() => {
            return Ok(read_only(&library, name));
        }
        // Removed, but the directory sync after it failed.
        Err(SexpError::ReadbackMismatch { path }) => {
            return Ok(super::mutation_outcome_uncertain(
                &path,
                OPERATION,
                format!(
                    "'{name}.kicad_mod' was removed, but the directory sync after it failed, so \
                     whether the removal is durable is not known"
                ),
            ));
        }
        Err(error) => return Err(error.into()),
    }

    Ok(CallToolResult::json(&json!({
        "success": true,
        "library_path": library.display().to_string(),
        "name": name,
        "removed_path": path.display().to_string(),
        "kept_references": format!(
            "Symbols whose Footprint field names '{name}', and footprints placed on boards, still \
             name it and no longer find it in this library, as after a delete in KiCad. Point a \
             symbol's Footprint field at another footprint with set_symbol_properties."
        ),
    })))
}

/// The library's footprint files: each `*.kicad_mod` regular file's stem and
/// path, the extension matched as the filesystem matches it. A folder, pipe or
/// broken link with that name is not a footprint KiCad can read.
fn footprint_files(library: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(library)? {
        let path: PathBuf = entry?.path();
        let is_footprint = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                if cfg!(windows) {
                    extension.eq_ignore_ascii_case("kicad_mod")
                } else {
                    extension == "kicad_mod"
                }
            })
            && path.is_file();
        if let (true, Some(stem)) = (is_footprint, path.file_stem().and_then(|s| s.to_str())) {
            files.push((stem.to_string(), path.clone()));
        }
    }
    Ok(files)
}

/// The footprint's text, read under its document lock. A file removed since
/// the library was listed is `file_not_found`; a lock that cannot be taken
/// stays an error of its own.
fn read_footprint(path: &Path) -> anyhow::Result<Result<String, CallToolResult>> {
    match copperpour_sexp::read_consistent_with_stage(path) {
        Ok(source) => Ok(Ok(source)),
        Err(copperpour_sexp::DocumentReadError::Document(SexpError::Io(error)))
            if error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::file_not_found(path),
                format!(
                    "{OPERATION} removed nothing: '{}' went away after the library was listed",
                    path.display()
                ),
            )))
        }
        Err(error) => Err(SexpError::from(error).into()),
    }
}

/// What the system answers for a file it will not remove: a folder without
/// write permission, or a read-only filesystem (`EROFS`, or write-protected
/// media on Windows), which KiCad refuses as a library that is not writable.
fn refused_as_read_only(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
    )
}

/// What KiCad refuses to remove: expected, so `plan_blocked`, and nothing is
/// removed.
fn read_only(library: &Path, name: &str) -> CallToolResult {
    let reason = format!("'{name}' in '{}' is read only", library.display());
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: OPERATION.to_string(),
            reasons: vec![reason.clone()],
        },
        format!("{OPERATION} removed nothing: {reason}"),
    )
}

#[cfg(test)]
#[path = "footprint_delete_tests.rs"]
mod tests;
