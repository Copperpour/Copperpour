//! `create_schematic` — write a new root schematic file and report which
//! project, if any, owns the directory it lands in.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{ToolContext, get_path, invalid_arg, opt_str};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    SexpError,
    paths::display_path,
    writer::{kicad_editor_lock_path, parent_directory, write_new_atomic_verified},
};
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::Path;

pub(crate) async fn handle_create_schematic(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "path")?;
    let size = opt_str(args, "size").unwrap_or("A4").to_string();
    let portrait = args["portrait"].as_bool().unwrap_or(false);
    let (w, h) = match paper_dimensions(&size) {
        Ok(dims) => dims,
        Err(e) => return Ok(e),
    };
    let (width_mm, height_mm) = if portrait { (h, w) } else { (w, h) };
    if let Some(refusal) = target_refusal(&path) {
        return Ok(refusal);
    }

    // Build a minimal valid schematic and save via cse's atomic writer.
    let template = crate::tools::blank_schematic_template_with_paper(&size, portrait);
    // Write the template then immediately load/save through cse so the file
    // is normalised to cse's writer output format.
    if let Err(error) = write_new_atomic_verified(&path, &template) {
        return match write_refusal(&path, &error) {
            Some(refusal) => Ok(refusal),
            None => Err(error.into()),
        };
    }
    // The file exists now, so a failure from here on is not a refusal.
    if let Err(error) = cse::Schematic::load(&path).and_then(|sch| sch.overwrite()) {
        let error = anyhow::Error::from(error);
        if crate::tools::readback_mismatch_path(&error).is_some() {
            return Err(error);
        }
        return Ok(crate::tools::mutation_outcome_uncertain(
            &path,
            "create_schematic",
            format!("the created schematic could not be rewritten: {error}"),
        ));
    }
    let ownership = ownership_report(crate::tools::resolve_schematic_ownership(&path));
    Ok(CallToolResult::json(&json!({
        "created": path.display().to_string(),
        "size": size,
        "portrait": portrait,
        "width_mm": width_mm,
        "height_mm": height_mm,
        "ownership": ownership
    })))
}

/// The refusal for a `path` where no new file can be created, as the file
/// system shows it now.
fn target_refusal(path: &Path) -> Option<CallToolResult> {
    // `Path` drops a trailing separator or `.`, which the file system does not.
    let text = path.as_os_str().to_string_lossy();
    let last = text.rsplit(std::path::is_separator).next();
    if matches!(last, None | Some("" | "." | "..")) || path.file_name().is_none() {
        return Some(path_refusal(
            path,
            "it does not name a file",
            "Pass <folder>/<name>.kicad_sch",
        ));
    }
    match std::fs::symlink_metadata(path) {
        Ok(found) if found.is_dir() => Some(path_refusal(
            path,
            "it is a folder",
            "Pass <folder>/<name>.kicad_sch",
        )),
        Ok(_) => Some(exists_refusal(path)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            folder_refusal(path)
        }
        Err(error) => system_refusal(path, &error),
    }
}

fn exists_refusal(path: &Path) -> CallToolResult {
    let shown = display_path(path);
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![shown.clone()],
        },
        format!(
            "'{shown}' already exists, so create_schematic wrote nothing. Pass a path that does \
             not exist yet, or edit the existing file with the other schematic tools."
        ),
    )
}

/// The refusal for a create that failed with `error`, when `path` is why.
///
/// An I/O error can also be about Copperpour's own lock file, so what the
/// file system says about `path` comes first. Of the writer's errors, only
/// two are used:
/// - `AlreadyExists`: another program was faster, or `path` is a Windows
///   device name such as `nul`.
/// - A name the system refuses although the folder can be written. Only the
///   final move finds a name that the target's file system does not allow, or
///   a path over 260 characters on Windows (`NotFound`). An error about the
///   lock file carries no system code.
fn write_refusal(path: &Path, error: &SexpError) -> Option<CallToolResult> {
    let SexpError::Io(error) = error else {
        return None;
    };
    target_refusal(path)
        .or_else(|| (error.kind() == ErrorKind::AlreadyExists).then(|| exists_refusal(path)))
        .or_else(|| folder_write_refusal(path))
        .or_else(|| {
            let refused_name = error.raw_os_error().is_some()
                && matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::InvalidFilename | ErrorKind::InvalidInput
                );
            refused_name.then(|| path_refusal(path, &error.to_string(), SHORTER))
        })
}

/// The refusal when the folder `path` would be created in is not there.
fn folder_refusal(path: &Path) -> Option<CallToolResult> {
    let folder = parent_directory(path);
    let shown = display_path(folder);
    match std::fs::metadata(folder) {
        Ok(found) if found.is_dir() => lock_name_refusal(path),
        Ok(_) => Some(path_refusal(
            path,
            &format!("'{shown}' is not a folder"),
            "Choose a path in an existing folder",
        )),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Some(path_refusal(
                path,
                &format!("the folder '{shown}' does not exist"),
                "Create it first, or choose a path in an existing folder",
            ))
        }
        Err(error) => system_refusal(path, &error),
    }
}

/// The refusal for a file name that is valid itself, but leaves no room for
/// the longer name of the lock file KiCad puts beside an open schematic.
fn lock_name_refusal(path: &Path) -> Option<CallToolResult> {
    let error = std::fs::symlink_metadata(kicad_editor_lock_path(path)?).err()?;
    (error.kind() == ErrorKind::InvalidFilename).then(|| system_refusal(path, &error))?
}

/// The refusal when no file can be created in `path`'s folder, found by
/// creating a temporary one there, as the writer does.
fn folder_write_refusal(path: &Path) -> Option<CallToolResult> {
    let error = tempfile::tempfile_in(parent_directory(path)).err()?;
    system_refusal(path, &error)
}

const SHORTER: &str = "Choose a shorter path with a valid file name";

fn system_refusal(path: &Path, error: &std::io::Error) -> Option<CallToolResult> {
    let advice = match error.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            "Choose a path in a writable folder"
        }
        // A NUL in the path is `InvalidInput`.
        ErrorKind::InvalidFilename | ErrorKind::InvalidInput => SHORTER,
        _ => return None,
    };
    Some(path_refusal(path, &error.to_string(), advice))
}

fn path_refusal(path: &Path, cause: &str, advice: &str) -> CallToolResult {
    invalid_arg(
        "path",
        format!(
            "cannot create '{}': {cause}. {advice}. Nothing was written.",
            display_path(path)
        ),
    )
}

fn ownership_report(
    resolved: Result<Option<crate::tools::SchematicOwnership>, crate::tools::SchematicTargetError>,
) -> Value {
    match resolved {
        Ok(None) => json!({ "status": "standalone" }),
        Ok(Some(owner)) => json!({
            "status": "owned",
            "project_file": owner.project_file.display().to_string(),
            "root_schematic": owner.root_schematic.display().to_string(),
        }),
        Err(crate::tools::SchematicTargetError::ProjectConflict {
            target,
            roots,
            reason: crate::tools::ProjectConflictReason::Unlinked,
        }) => {
            let candidate_roots: Vec<String> =
                roots.iter().map(|r| r.display().to_string()).collect();
            let next_calls = crate::tools::unlinked_schematic_next_calls(&target, &roots);
            json!({
                "status": "unlinked",
                "candidate_roots": candidate_roots,
                "next_calls": next_calls,
                "note": "This schematic is not linked from any candidate project root. Writes to it will be refused with an ownership conflict until it is linked with add_hierarchical_sheet (or moved outside unrelated projects if it is a standalone schematic)."
            })
        }
        Err(
            ref error @ crate::tools::SchematicTargetError::ProjectConflict {
                ref roots,
                ref reason,
                ..
            },
        ) => {
            let candidate_roots: Vec<String> =
                roots.iter().map(|r| r.display().to_string()).collect();
            let reason_str = match reason {
                crate::tools::ProjectConflictReason::MultipleOwners => "multiple_owners",
                crate::tools::ProjectConflictReason::IncompleteHierarchy { .. } => {
                    "incomplete_hierarchy"
                }
                crate::tools::ProjectConflictReason::Unlinked => "unlinked",
            };
            json!({
                "status": "conflict",
                "reason": reason_str,
                "candidate_roots": candidate_roots,
                "note": error.to_string(),
            })
        }
        Err(error) => json!({
            "status": "unknown",
            "reason": error.to_string(),
        }),
    }
}

pub(crate) use copperpour_tool_api::tools::title_block_args::paper_dimensions;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;
    use std::io::Error;

    #[test]
    fn a_failed_create_blames_the_path_only_for_its_own_faults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.kicad_sch");
        let kind = |error| extract_error_kind(&write_refusal(&path, &error)?);
        let io = |kind| SexpError::Io(Error::new(kind, "cannot open a lock file"));

        // Another program created the file after the first look.
        assert_eq!(
            kind(io(ErrorKind::AlreadyExists)).as_deref(),
            Some("conflict")
        );
        // The folder can be written, so these are about something else.
        assert_eq!(kind(io(ErrorKind::PermissionDenied)), None);
        assert_eq!(kind(io(ErrorKind::StorageFull)), None);
        assert_eq!(kind(io(ErrorKind::NotFound)), None);
        // What the final move returns for a name the file system refuses.
        let invalid = Error::from_raw_os_error(if cfg!(windows) { 87 } else { 22 });
        assert_eq!(invalid.kind(), ErrorKind::InvalidInput);
        assert_eq!(
            kind(SexpError::Io(invalid)).as_deref(),
            Some("invalid_argument")
        );
        // The file was created: never a refusal.
        std::fs::write(&path, "created").unwrap();
        let path = path.clone();
        assert_eq!(kind(SexpError::ReadbackMismatch { path }), None);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
