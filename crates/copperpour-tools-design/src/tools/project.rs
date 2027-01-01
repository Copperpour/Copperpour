//! `project` toolset — create, open, save, and snapshot KiCAD projects.
//!
//! Tools: create_project, import_design, open_project, save_project, get_project_info,
//! snapshot_project
//!
//! KiCAD interface:
//!   - create_project   → file system (template)
//!   - open_project     → IPC open-document query
//!   - save_project     → IPC board.save()
//!   - get_project_info → file system read
//!   - snapshot_project → kicad-cli export PDF

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::{
    ContextInternals, ToolContext, ToolDef, get_path, invalid_arg, opt_str, opt_string, require_str,
};
use copperpour_sexp::{
    FileTransition, SexpError, TransactionConflictKind, TransactionFailure,
    commit_file_transaction, try_commit_file_transaction,
};
use serde_json::json;
use std::path::{Path, PathBuf};

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "create_project",
            "Create a new KiCAD project at the given path. Creates the directory, \
             a blank .kicad_pro file, an empty .kicad_sch schematic, and a blank \
             .kicad_pcb board file. Refuses to replace any existing project file.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Directory path where the project will be created"
                    },
                    "name": {
                        "type": "string",
                        "description": "Project name (used as filename stem)"
                    }
                },
                "required": ["path", "name"]
            }),
            |args, ctx| async move { handle_create_project(args, ctx).await }
        ),
        tool!(
            "import_design",
            "Import a board, a schematic or both from another EDA program (Eagle, Altium, PADS, \
             CADSTAR, P-CAD and others; KiCad detects the format) as a new KiCad project. \
             Writes only to output_dir, which must not exist yet, and names the project after \
             it. Returns the files, KiCad's import reports, and notes to act on. The result \
             needs review: run ERC and DRC next. KiCad 11 leaves out text and graphics on a \
             source layer whose kicad_layer is UNDEFINED or empty in the board report's \
             layer_mapping. On KiCad 10 a schematic is unsupported_capability, a board comes \
             without a project file, its report names no skipped items, and items on unmapped \
             layers stay on the layer UNDEFINED, which kicad-cli refuses to load.",
            json!({
                "type": "object",
                "properties": {
                    "board_file": {
                        "type": "string",
                        "description": "Board file to import. Pass board_file, schematic_file or both"
                    },
                    "schematic_file": {
                        "type": "string",
                        "description": "Schematic file to import; KiCad 11 only"
                    },
                    "output_dir": {
                        "type": "string",
                        "description": "New folder for the project, in an existing folder"
                    }
                },
                "required": ["output_dir"]
            }),
            |args, ctx| async move { super::import_design::handle_import_design(args, ctx).await }
        ),
        tool!(
            "open_project",
            "List PCB documents open in the running KiCad UI and optionally check whether \
             one specific KiCad project or board is open over IPC. When IPC does not answer, \
             ipc_failure includes kind, message, and structured recovery guidance.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Optional path to a .kicad_pro project or .kicad_pcb board to check"
                    }
                },
                "required": []
            }),
            |args, ctx| async move { handle_open_project(args, ctx).await }
        ),
        tool!(
            "save_project",
            "Save the currently open PCB board file via KiCAD IPC, then check the saved file \
             against the open board. Requires KiCAD to be running with IPC enabled and the board \
             open in the PCB Editor; saves only the board, not schematics.",
            json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            |args, ctx| async move { handle_save_project(args, ctx).await }
        ),
        tool!(
            "rename_project",
            "Rename a KiCAD project: renames the .kicad_pro/.kicad_sch/.kicad_pcb/.kicad_prl \
             files and the .kicad_dru custom rules, which KiCad loads by the board's name, \
             and rewrites the internal references that carry the old name. Renaming the \
             files alone is NOT enough — every symbol instance stores (project \"name\"), and \
             a mismatch there makes KiCAD treat the design as unannotated, losing every \
             reference designator. Equivalent to eeschema's File > Save As. Use dry_run first. \
             Destination collisions detected during preflight, for the files, the -backups \
             folder and the folder renamed by rename_directory, return conflict with the paths.",
            json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Path to the existing .kicad_pro file" },
                    "new_name": { "type": "string", "description": "New project name, without extension" },
                    "rename_directory": { "type": "boolean", "description": "Also rename the containing folder when it matches the old project name. Default false.", "default": false },
                    "dry_run": { "type": "boolean", "description": "Report the planned changes without touching anything. Default false.", "default": false }
                },
                "required": ["project", "new_name"]
            }),
            |args, ctx| async move { handle_rename_project(args, ctx).await }
        ),
        tool!(
            "get_project_info",
            "Read project metadata from a .kicad_pro file. Returns the project name, \
             schematic and PCB paths, last modified time, project-file format version, \
             and the generator versions recorded by the sibling design files. The \
             compatibility kicad_version is null when those siblings disagree.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the .kicad_pro project file"
                    }
                },
                "required": ["path"]
            }),
            |args, ctx| async move { handle_get_project_info(args, ctx).await }
        ),
        tool!(
            "snapshot_project",
            "Export the schematic and PCB to PDF as a timestamped snapshot/checkpoint. \
             Useful for saving progress before major edits.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": {
                        "type": "string",
                        "description": "Path to .kicad_sch file"
                    },
                    "pcb": {
                        "type": "string",
                        "description": "Optional: path to .kicad_pcb file"
                    },
                    "output_dir": {
                        "type": "string",
                        "description": "Directory to write snapshot PDFs"
                    },
                    "label": {
                        "type": "string",
                        "description": "Optional label to include in the filename"
                    }
                },
                "required": ["schematic", "output_dir"]
            }),
            |args, ctx| async move { handle_snapshot_project(args, ctx).await }
        ),
        super::downgrade::tool(),
        tool!(
            "open_schematic_viewer",
            "Open a live browser viewer for a project's saved files: its schematic sheets and, on a \
             PCB tab, its board with layer toggles. Returns an authenticated loopback URL; \
             auto-refreshes on saved changes. Pass the root schematic for hierarchical designs. \
             Reuses the server context's viewer for the same root and board. Set open_browser=false for headless use. \
             The service stops on stdio disconnect or HTTP server shutdown; keep the returned URL private. \
             A startup failure returns plan_blocked with its diagnostic.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": {
                        "type": "string",
                        "description": "Path to the root .kicad_sch file to view"
                    },
                    "board": {
                        "type": "string",
                        "description": "Path to the .kicad_pcb file to show (default: the one beside the schematic with its name, once it exists)"
                    },
                    "open_browser": {
                        "type": "boolean",
                        "default": true,
                        "description": "Ask the OS to open the viewer URL (false returns the URL without launching a browser)"
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_open_viewer(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

fn existing_project_paths(paths: &[PathBuf]) -> std::io::Result<Vec<PathBuf>> {
    let mut existing = Vec::new();
    for path in paths {
        match std::fs::symlink_metadata(path) {
            Ok(_) => existing.push(path.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(existing)
}

fn project_conflict(paths: Vec<PathBuf>) -> CallToolResult {
    let paths: Vec<String> = paths
        .into_iter()
        .map(|path| copperpour_sexp::paths::display_path(&path))
        .collect();
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: paths.clone(),
        },
        format!(
            "Project creation would replace existing path(s): {}",
            paths.join(", ")
        ),
    )
}

fn map_create_project_transaction_error(error: SexpError) -> anyhow::Result<CallToolResult> {
    match error {
        SexpError::TransactionConflict {
            path,
            kind: TransactionConflictKind::BeforeImage,
            ..
        } => Ok(project_conflict(vec![path])),
        SexpError::TransactionConflict {
            path,
            journal,
            kind: TransactionConflictKind::Recovery,
            ..
        } => Ok(crate::tools::stuck_transaction_journal_result(
            &journal,
            &path,
            "create_project",
        )),
        SexpError::TransactionConflict {
            path,
            journal,
            kind: TransactionConflictKind::AfterImage,
            ..
        } => Ok(crate::tools::transaction_after_image_result(
            &journal,
            &path,
            "create_project",
        )),
        other => Err(other.into()),
    }
}

fn create_project_files(
    project_dir: &Path,
    name: &str,
    pro_path: &Path,
    sch_path: &Path,
    pcb_path: &Path,
) -> Result<(), SexpError> {
    commit_file_transaction(
        project_dir,
        vec![
            FileTransition::create(pro_path, blank_kicad_pro(name)),
            FileTransition::create(sch_path, blank_kicad_sch()),
            FileTransition::create(pcb_path, blank_kicad_pcb()),
        ],
    )?;
    Ok(())
}

async fn handle_create_project(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "path")?;
    let name = match require_str(args, "name") {
        Ok(n) => n.to_string(),
        Err(e) => return Ok(e),
    };
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".kicad_pro"))
    {
        return Ok(invalid_arg(
            "path",
            "pass the containing directory as 'path' and the project filename stem as 'name'",
        ));
    }

    let pro_path = path.join(format!("{}.kicad_pro", name));
    let sch_path = path.join(format!("{}.kicad_sch", name));
    let pcb_path = path.join(format!("{}.kicad_pcb", name));
    let project_paths = vec![pro_path.clone(), sch_path.clone(), pcb_path.clone()];

    let existing = tokio::task::spawn_blocking({
        let project_paths = project_paths.clone();
        move || existing_project_paths(&project_paths)
    })
    .await??;
    if !existing.is_empty() {
        return Ok(project_conflict(existing));
    }

    tokio::fs::create_dir_all(&path).await?;

    let transaction = tokio::task::spawn_blocking({
        let project_dir = path.clone();
        let name = name.clone();
        let pro_path = pro_path.clone();
        let sch_path = sch_path.clone();
        let pcb_path = pcb_path.clone();
        move || create_project_files(&project_dir, &name, &pro_path, &sch_path, &pcb_path)
    })
    .await?;
    match transaction {
        Ok(()) => {}
        Err(error) => return map_create_project_transaction_error(error),
    }

    Ok(CallToolResult::json(&json!({
        "created": true,
        "project_file": pro_path.display().to_string(),
        "schematic": sch_path.display().to_string(),
        "pcb": pcb_path.display().to_string()
    })))
}

fn requested_board_path(
    args: &serde_json::Value,
) -> Result<Option<(String, PathBuf)>, CallToolResult> {
    let Some(value) = args.get("path").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Some(raw) = value.as_str().filter(|path| !path.trim().is_empty()) else {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "path".to_string(),
                reason: "must be a non-empty .kicad_pro or .kicad_pcb path".to_string(),
            },
            "Argument 'path' must be a non-empty .kicad_pro or .kicad_pcb path",
        ));
    };
    let requested = PathBuf::from(raw);
    let extension = requested
        .extension()
        .and_then(|extension| extension.to_str());
    let board = match extension {
        Some(extension) if extension.eq_ignore_ascii_case("kicad_pro") => {
            requested.with_extension("kicad_pcb")
        }
        Some(extension) if extension.eq_ignore_ascii_case("kicad_pcb") => requested.clone(),
        _ => {
            return Err(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "path".to_string(),
                    reason: "must end in .kicad_pro or .kicad_pcb".to_string(),
                },
                "Argument 'path' must end in .kicad_pro or .kicad_pcb",
            ));
        }
    };
    Ok(Some((raw.to_string(), board)))
}

async fn handle_open_project(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let requested = match requested_board_path(args) {
        Ok(requested) => requested,
        Err(error) => return Ok(error),
    };
    // Read once: the Ping and the reported address must be the same endpoint.
    let endpoint = ctx.ipc_endpoint();
    let ipc = endpoint.client();
    let ping = ipc.ping_outcome();
    let connected = ping.is_responsive();
    let (open_boards, open_boards_error) = if connected {
        match ipc.get_open_board_paths() {
            Ok(paths) => (
                paths
                    .into_iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>(),
                None,
            ),
            Err(error) => (Vec::new(), Some(format!("{error:#}"))),
        }
    } else {
        (Vec::new(), None)
    };
    let (requested_path, requested_board, requested_open, requested_check_error) = match requested {
        Some((project_or_board, board)) if connected => match ipc.find_open_board(&board) {
            Ok(_) => {
                ctx.board_session.observe_live(&board);
                (
                    Some(project_or_board),
                    Some(board.display().to_string()),
                    Some(true),
                    None,
                )
            }
            Err(error) => (
                Some(project_or_board),
                Some(board.display().to_string()),
                Some(false),
                Some(format!("{error:#}")),
            ),
        },
        Some((project_or_board, board)) => (
            Some(project_or_board),
            Some(board.display().to_string()),
            None,
            None,
        ),
        None => (None, None, None, None),
    };

    let message = if !connected {
        unanswered_message(&ping)
    } else if requested_open == Some(true) {
        "The requested board is open in KiCad."
    } else if requested_open == Some(false) {
        "KiCad IPC is available, but the requested board is not open."
    } else {
        "KiCad IPC is available; open PCB documents are listed in open_boards."
    };

    Ok(CallToolResult::json(&json!({
        "kicad_ui_running": connected,
        "ipc_available": connected,
        "ipc_address": endpoint.address(),
        "ipc_failure": crate::tools::ipc_failure_evidence_for_endpoint(&endpoint, &ping),
        "open_board_count": open_boards.len(),
        "open_boards": open_boards,
        "open_boards_error": open_boards_error,
        "requested_path": requested_path,
        "requested_board": requested_board,
        "requested_open": requested_open,
        "requested_check_error": requested_check_error,
        "message": message
    })))
}

/// The headline for an `open_project` call KiCad did not answer.
///
/// Chosen from the typed failure, so the recovery step it names is the one
/// that applies: "start KiCad" is wrong advice when KiCad is listening and
/// refused this account.
fn unanswered_message(ping: &copperpour_ipc::PingOutcome) -> &'static str {
    use copperpour_ipc::{PingOutcome, UnreachableReason};
    match ping {
        PingOutcome::Unreachable {
            reason: UnreachableReason::AccessDenied,
            ..
        } => {
            "The KiCad IPC endpoint refused this account, likely a different account or a \
             restrictive ACL; run Copperpour as the same operating-system user as KiCad. See \
             ipc_failure."
        }
        PingOutcome::Unreachable {
            reason: UnreachableReason::HandshakeFailed,
            ..
        } => {
            "A listener at the KiCad IPC address did not complete NNG's handshake, so it is \
             probably not KiCad; see ipc_failure."
        }
        PingOutcome::RequestFailed { .. } => {
            "The KiCad IPC request did not complete and may have reached the endpoint; a KiCad \
             status in ipc_failure proves receipt, and KiCad may still be starting."
        }
        PingOutcome::Responsive | PingOutcome::Unreachable { .. } => {
            "KiCad IPC is not reachable. Start KiCad and enable the IPC API, or work in file-only mode."
        }
    }
}

async fn handle_save_project(
    _args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let ipc = ctx.ipc_endpoint().client();
    tokio::task::spawn_blocking(move || {
        // The board is named before the save is sent, so a save whose reply
        // is lost can still be checked, or reported, against it when KiCad
        // stops answering afterwards. A failure here sends no save.
        let open = match ipc.get_open_board_paths() {
            Ok(open) => open,
            Err(error) => return unsaved_result(error),
        };
        // KiCad acknowledges a save whose write failed (`handleSaveDocument`
        // ignores `SaveBoard()`'s result), and answers a save once the file
        // is written, so a reply that never came may still be a save that
        // happened: either way the saved file is what shows the save.
        let lost_reply = match ipc.save_board() {
            Ok(()) => None,
            Err(error) if error.is::<copperpour_ipc::client::CommitBlocked>() => {
                return Ok(crate::tools::ipc_uncertain_result(&format!("{error:#}")));
            }
            // Only the save's own reply: a lost reply to the lookup before
            // it means no save was sent.
            Err(error) => match error
                .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
                .filter(|unknown| unknown.command == "kiapi.common.commands.SaveDocument")
            {
                Some(unknown) => Some(unknown.reason.clone()),
                None => return unsaved_result(error),
            },
        };
        let answer = lost_reply.as_ref().map_or_else(
            || {
                "KiCad acknowledged the save (it also does when it could not write the file, \
                 and shows its own error then)"
                    .to_string()
            },
            |lost| format!("KiCad's reply to the save did not arrive ({lost})"),
        );
        let uncertain = |path: String, why: String| {
            let reason = format!("{answer}, {why}");
            CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: "save_project".to_string(),
                    path,
                    reason: reason.clone(),
                },
                format!(
                    "The save may or may not have been written. {reason}. Do not save again \
                     blindly; compare the board in KiCad with the file first."
                ),
            )
        };
        // KiCad sends a save only with one board open; a different set seen
        // just before it means the editor changed under the call.
        let board = match <[_; 1]>::try_from(open) {
            Ok([board]) => board,
            Err(open) => {
                let seen = open
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Ok(uncertain(
                    seen.clone(),
                    format!(
                        "and the boards open just before it ({}) were not one board to compare",
                        if seen.is_empty() { "none" } else { &seen }
                    ),
                ));
            }
        };
        Ok(match super::drc::verify_saved_board(&ipc, &board) {
            Ok(_) => CallToolResult::text(match &lost_reply {
                None => "Board saved successfully.".to_string(),
                Some(lost) => format!(
                    "Board saved successfully. KiCad's reply to the save did not arrive \
                     ({lost}), but the saved file matches the open board."
                ),
            }),
            Err(reason) => uncertain(
                board.display().to_string(),
                format!(
                    "and the saved file could not be shown to match the open board: {reason:#}"
                ),
            ),
        })
    })
    .await?
}

/// The refusal for a save KiCad did not write: the board lookup failed, the
/// save never reached KiCad, KiCad has no PCB editor at the endpoint, or KiCad
/// is busy or still starting, which it answers before handling a request
/// (`checkForBusy` in `handleSaveDocument`, KiCad 10's
/// `pcbnew/api/api_handler_pcb.cpp`). Any other error, including a lost or
/// unreadable reply to a board lookup and an unexpected status, stays
/// reportable.
fn unsaved_result(error: anyhow::Error) -> anyhow::Result<CallToolResult> {
    if error.is::<copperpour_ipc::client::IpcOutcomeUnknown>() {
        return Err(error);
    }
    Ok(match copperpour_ipc::IpcFailure::from_error(error) {
        copperpour_ipc::IpcFailure::Rejected {
            message,
            status: Some(status),
        } if status == "AS_UNHANDLED" => crate::tools::ipc_unserved_result(
            crate::tools::BoardEditorAbsence::NoPcbEditor,
            &message,
        ),
        copperpour_ipc::IpcFailure::Rejected {
            message,
            status: Some(status),
        } if crate::tools::pcb_board::UNREADY_STATUSES.contains(&status.as_str()) => {
            let (cause, advice) = crate::tools::pcb_board::unready(&status);
            let not_ready = status == "AS_NOT_READY";
            let failure = copperpour_ipc::IpcFailure::Rejected {
                message: message.clone(),
                status: Some(status),
            };
            let mut recovery = crate::tools::ipc_recovery::for_ipc_failure(&failure);
            if not_ready {
                recovery.cause = "kicad_not_ready".to_string();
            }
            recovery.mutation_outcome = "none".to_string();
            recovery.retry_prerequisites = vec![advice.to_string()];
            CallToolResult::error_kind_with_recovery(
                ToolErrorKind::EditorUnavailable {
                    editor: "pcb".to_string(),
                    reason: message.clone(),
                },
                format!("{cause}, so the board was not saved: {message}. {advice}"),
                recovery,
            )
        }
        failure => crate::tools::ipc_failure_result(failure),
    })
}

async fn handle_get_project_info(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "path")?;
    if path.to_str().is_some_and(|path| path.contains('\0')) {
        return Ok(invalid_arg("path", "must not contain a NUL byte"));
    }

    // A plain read, not the cooperative lock: this tool only reports
    // metadata, so it must not fail on the lock state or create state for a
    // project it does not modify. Expected read failures are classified by
    // I/O kind below; unexpected kinds propagate (with the path named) to
    // the dispatcher's reportable `handler_error`, as in the shared readers.
    let content = match tokio::fs::read_to_string(&path).await {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Project file not found: {}", path.display()),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(malformed_project_file(
                &path,
                error.to_string(),
                format!(
                    "Cannot read project file '{}': {error}. Restore a valid UTF-8 \
                     .kicad_pro copy, or fix its encoding in a text editor, then retry.",
                    path.display()
                ),
            ));
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::IsADirectory
                || (error.kind() == std::io::ErrorKind::PermissionDenied && path.is_dir()) =>
        {
            return Ok(invalid_arg(
                "path",
                format!(
                    "expected a .kicad_pro project file, got a directory: '{}'",
                    path.display()
                ),
            ));
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::NotADirectory
                    | std::io::ErrorKind::InvalidFilename
            ) =>
        {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!(
                    "Project file could not be read at '{}': {error}. Check that the path \
                     names a readable .kicad_pro file and that its permissions allow \
                     reading it.",
                    path.display()
                ),
            ));
        }
        Err(error) if !path.exists() => {
            // The path does not resolve to a file (a symlink loop): as
            // `!path.exists()` answered before this classification, that is
            // `file_not_found`.
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!(
                    "Project file not found at '{}': {error}. Check that the path \
                     names the .kicad_pro file.",
                    path.display()
                ),
            ));
        }
        Err(error) => {
            return Err(anyhow::anyhow!(
                "Project file could not be read at '{}': {error}",
                path.display()
            ));
        }
    };

    // KiCad's JSON parser skips a UTF-8 BOM; serde_json does not.
    let json_text = content.strip_prefix('\u{feff}').unwrap_or(&content);
    let pro: serde_json::Value = match serde_json::from_str(json_text) {
        Ok(pro) => pro,
        Err(error) => {
            return Ok(malformed_project_file(
                &path,
                format!("malformed_json: {error}"),
                format!(
                    "The project file '{}' is not valid JSON ({error}). Fix the JSON in \
                     the .kicad_pro file or restore a valid copy, then retry.",
                    path.display()
                ),
            ));
        }
    };
    if !pro.is_object() {
        return Ok(malformed_project_file(
            &path,
            "not_a_project: the JSON root is not an object".to_string(),
            format!(
                "The project file '{}' is JSON but not a KiCad project (its root is not \
                 an object). Restore a valid .kicad_pro copy, then retry.",
                path.display()
            ),
        ));
    }

    let dir = path.parent().unwrap_or(&path);
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();

    let sch = dir.join(format!("{}.kicad_sch", stem));
    let pcb = dir.join(format!("{}.kicad_pcb", stem));

    let meta = tokio::fs::metadata(&path).await.ok();
    let modified = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());

    let schematic_generator_version = read_generator_version(&sch).await;
    let pcb_generator_version = read_generator_version(&pcb).await;
    let kicad_version = match (
        schematic_generator_version.as_deref(),
        pcb_generator_version.as_deref(),
    ) {
        (Some(schematic), Some(pcb)) if schematic == pcb => Some(schematic.to_string()),
        (Some(schematic), None) => Some(schematic.to_string()),
        (None, Some(pcb)) => Some(pcb.to_string()),
        _ => None,
    };

    Ok(CallToolResult::json(&json!({
        "name": stem,
        "path": path.display().to_string(),
        "schematic": sch.display().to_string(),
        "schematic_exists": sch.exists(),
        "pcb": pcb.display().to_string(),
        "pcb_exists": pcb.exists(),
        "last_modified_unix": modified,
        "project_file_version": pro.get("meta").and_then(|m| m.get("version")),
        "schematic_generator_version": schematic_generator_version,
        "pcb_generator_version": pcb_generator_version,
        "kicad_version": kicad_version
    })))
}

fn malformed_project_file(path: &Path, reason: String, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: path.display().to_string(),
            reason,
        },
        message,
    )
}

async fn read_generator_version(path: &Path) -> Option<String> {
    let content = tokio::fs::read_to_string(path).await.ok()?;
    let root = copperpour_sexp::parse_sexp(&content).ok()?;
    root.find_str("generator_version").map(str::to_owned)
}

async fn handle_snapshot_project(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let schematic = get_path(args, "schematic")?;
    let output_dir = get_path(args, "output_dir")?;
    let label = opt_str(args, "label").unwrap_or("snapshot");

    tokio::fs::create_dir_all(&output_dir).await?;

    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let stem = schematic
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();

    let pdf_name = format!("{}_{}_{}.pdf", stem, label, ts);
    let pdf_path = output_dir.join(&pdf_name);

    let exported = crate::tools::cli::export_schematic_pdf(
        &ctx.config.kicad_cli,
        &schematic,
        &pdf_path,
        &crate::tools::cli::SchematicPdfOptions::default(),
    )
    .await;
    let from_root = match exported {
        Ok(from_root) => from_root,
        Err(error) => return crate::tools::subsheet::subsheet_refusal(error, "schematic"),
    };

    let mut result = json!({
        "snapshot": pdf_path.display().to_string(),
        "label": label,
        "timestamp": ts
    });
    if let Some(plot) = from_root {
        result["plotted_from_root"] = json!(plot);
    }

    // Optionally snapshot PCB too
    if let Some(pcb_str) = opt_str(args, "pcb") {
        let pcb = PathBuf::from(pcb_str);
        let pcb_pdf_name = format!("{}_pcb_{}_{}.pdf", stem, label, ts);
        let pcb_pdf_path = output_dir.join(&pcb_pdf_name);
        let layers = &["F.Cu", "B.Cu", "F.Silkscreen", "B.Silkscreen", "Edge.Cuts"];
        crate::tools::cli::export_pdf(&ctx.config.kicad_cli, &pcb, &pcb_pdf_path, layers, false)
            .await?;
        result["pcb_snapshot"] = json!(pcb_pdf_path.display().to_string());
    }

    Ok(CallToolResult::json(&result))
}

async fn handle_open_viewer(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let open_browser = match args.get("open_browser") {
        None => true,
        Some(serde_json::Value::Bool(value)) => *value,
        Some(_) => return Ok(invalid_arg("open_browser", "must be a boolean")),
    };
    let board_path = match opt_string(args, "board") {
        Ok(path) => path.map(PathBuf::from),
        Err(refusal) => return Ok(refusal),
    };
    let root = match viewer_file("schematic", &sch_path) {
        Ok(root) => root,
        Err(refusal) => return Ok(refusal),
    };
    let own_board = root.with_extension("kicad_pcb");
    let board = match board_path.map(|path| viewer_file("board", &path)) {
        None => None,
        Some(Ok(board))
            if !board.is_file() || board.extension().is_none_or(|ext| ext != "kicad_pcb") =>
        {
            return Ok(invalid_arg("board", "must be a .kicad_pcb file"));
        }
        Some(Ok(board)) => Some(board).filter(|board| *board != own_board),
        Some(Err(refusal)) => return Ok(refusal),
    };
    let (url, reused) = match ctx
        .get_or_init_extension::<super::viewer::ViewerRegistry>()
        .open(
            &root,
            board.as_deref(),
            &ctx.config.kicad_cli,
            &ctx.config.kicad_binary,
        )
        .await
    {
        Ok(viewer) => viewer,
        Err(error) => {
            return Ok(viewer_plan_blocked(format!(
                "Start schematic viewer '{}': {error}",
                copperpour_sexp::paths::display_path(&root)
            )));
        }
    };
    let browser = if open_browser {
        super::viewer::launch_browser(&url).await
    } else {
        super::viewer::BrowserLaunch::not_requested()
    };
    Ok(CallToolResult::json(&json!({
        "launched": true,
        "viewer": "browser",
        "schematic": root,
        "board": Some(board.unwrap_or(own_board)).filter(|board| board.is_file()),
        "url": url,
        "reused": reused,
        "browser_launch_requested": open_browser,
        "browser_launch_succeeded": browser.succeeded,
        "browser_launch_error": browser.error,
        "note": "Browser viewer service is running for saved files until stdio disconnect or HTTP server shutdown. Browser launch status describes the OS opener, not proof of a visible browser. Open the returned URL manually if needed; keep its credential private."
    })))
}

/// The canonical path of the `document` to view.
fn viewer_file(document: &str, path: &Path) -> Result<PathBuf, CallToolResult> {
    path.canonicalize().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            CallToolResult::error_kind(
                ToolErrorKind::file_not_found(path),
                format!("Viewer {document} not found: {}", path.display()),
            )
        } else {
            viewer_plan_blocked(format!(
                "Resolve viewer {document} '{}': {error}",
                path.display()
            ))
        }
    })
}

fn viewer_plan_blocked(reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "open_schematic_viewer".to_string(),
            reasons: vec![reason.clone()],
        },
        reason,
    )
}

// ─── Blank file templates ──────────────────────────────────────────────────────

fn blank_kicad_pro(name: &str) -> String {
    format!(
        r#"{{
  "meta": {{
    "filename": "{name}.kicad_pro",
    "version": 1
  }},
  "board": {{
    "design_settings": {{}}
  }},
  "schematic": {{
    "legacy_lib_dir": "",
    "legacy_lib_list": []
  }}
}}
"#
    )
}

fn blank_kicad_sch() -> String {
    crate::tools::blank_schematic_template()
}

fn blank_kicad_pcb() -> &'static str {
    concat!(
        "(kicad_pcb\n",
        "\t(version 20260206)\n",
        "\t(generator \"copperpour\")\n",
        "\t(generator_version \"10.0\")\n",
        "\t(general\n",
        "\t\t(thickness 1.6)\n",
        "\t)\n",
        "\t(paper \"A4\")\n",
        "\t(layers\n",
        "\t\t(0 \"F.Cu\" signal)\n",
        "\t\t(31 \"B.Cu\" signal)\n",
        "\t\t(32 \"B.Adhes\" user \"B.Adhesive\")\n",
        "\t\t(33 \"F.Adhes\" user \"F.Adhesive\")\n",
        "\t\t(34 \"B.Paste\" user)\n",
        "\t\t(35 \"F.Paste\" user)\n",
        "\t\t(36 \"B.SilkS\" user \"B.Silkscreen\")\n",
        "\t\t(37 \"F.SilkS\" user \"F.Silkscreen\")\n",
        "\t\t(38 \"B.Mask\" user)\n",
        "\t\t(39 \"F.Mask\" user)\n",
        "\t\t(40 \"Dwgs.User\" user \"User.Drawings\")\n",
        "\t\t(41 \"Cmts.User\" user \"User.Comments\")\n",
        "\t\t(44 \"Edge.Cuts\" user)\n",
        "\t\t(45 \"Margin\" user)\n",
        "\t\t(46 \"B.CrtYd\" user \"B.Courtyard\")\n",
        "\t\t(47 \"F.CrtYd\" user \"F.Courtyard\")\n",
        "\t\t(48 \"B.Fab\" user)\n",
        "\t\t(49 \"F.Fab\" user)\n",
        "\t)\n",
        "\t(setup\n",
        "\t\t(pad_to_mask_clearance 0.05)\n",
        "\t)\n",
        ")\n",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    use copperpour_tool_api::test_support::test_ctx;

    mod structured_refusals {
        use super::super::rename_hierarchy_tests::body;
        use super::*;

        async fn call(dir: &Path, name: &str, arguments: serde_json::Value) -> CallToolResult {
            let handler = crate::test_handler(ServerConfig {
                kicad_cli: dir.join("absent-kicad-cli").display().to_string(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: true,
                eager_toolsets: true,
            })
            .await
            .expect("handler builds");
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 741, "method": "tools/call",
                    "params": { "name": name, "arguments": arguments }
                }))
                .await
                .expect("tools/call receives a response");
            assert!(response.error.is_none(), "tool errors are MCP results");
            let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
            assert!(result.is_error, "{result:?}");
            result
        }

        #[tokio::test]
        async fn project_path_without_parent() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().ancestors().last().unwrap();
            let result = call(
                dir.path(),
                "rename_project",
                json!({"project": root, "new_name": "new"}),
            )
            .await;
            let error = &body(&result)["error"];
            assert_eq!(error["kind"], "invalid_argument");
            assert_eq!(error["field"], "project");
            assert_eq!(error["reason"], "project path has no parent directory");
        }

        #[tokio::test]
        async fn project_path_without_stem() {
            let dir = tempfile::tempdir().unwrap();
            let result = call(
                dir.path(),
                "rename_project",
                json!({"project": ".", "new_name": "new"}),
            )
            .await;
            let error = &body(&result)["error"];
            assert_eq!(error["kind"], "invalid_argument");
            assert_eq!(error["field"], "project");
            assert_eq!(error["reason"], "project path has no file stem");
        }

        const PROJECT: &str =
            include_str!("../../../copperpour-core/tests/fixtures/multichannel_mixer.kicad_pro");
        const SCHEMATIC: &str =
            include_str!("../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch");

        #[tokio::test]
        async fn rename_collision_names_all_occupied_destinations() {
            let dir = tempfile::tempdir().unwrap();
            let source_project = dir.path().join("old.kicad_pro");
            let source_schematic = dir.path().join("old.kicad_sch");
            let target_project = dir.path().join("new.kicad_pro");
            let target_schematic = dir.path().join("new.kicad_sch");
            std::fs::write(&source_project, PROJECT).unwrap();
            std::fs::write(&source_schematic, SCHEMATIC).unwrap();
            let occupied_project = format!("{PROJECT}\n");
            let occupied_schematic = format!("{SCHEMATIC}\n");
            std::fs::write(&target_project, &occupied_project).unwrap();
            std::fs::write(&target_schematic, &occupied_schematic).unwrap();

            let result = call(
                dir.path(),
                "rename_project",
                json!({"project": source_project, "new_name": "new"}),
            )
            .await;
            let error = &body(&result)["error"];
            assert_eq!(error["kind"], "conflict");
            assert_eq!(error["paths"], json!([target_project, target_schematic]));
            assert_eq!(std::fs::read_to_string(source_project).unwrap(), PROJECT);
            assert_eq!(
                std::fs::read_to_string(source_schematic).unwrap(),
                SCHEMATIC
            );
            assert_eq!(
                std::fs::read_to_string(target_project).unwrap(),
                occupied_project
            );
            assert_eq!(
                std::fs::read_to_string(target_schematic).unwrap(),
                occupied_schematic
            );
        }

        /// The project file moves, then the filesystem rejects the schematic's
        /// move, and the project file is moved back.
        #[tokio::test]
        async fn filesystem_rejected_rename() {
            let dir = tempfile::tempdir().unwrap();
            let source_project = dir.path().join("old.kicad_pro");
            let source_schematic = dir.path().join("old.kicad_sch");
            std::fs::write(&source_project, PROJECT).unwrap();
            std::fs::write(&source_schematic, SCHEMATIC).unwrap();
            // Taken after the checks. No platform renames a file onto a
            // non-empty directory.
            let blocker = dir.path().join("new.kicad_sch");
            rename_rewrite_hook::set_before_renames({
                let blocker = blocker.clone();
                move |_| {
                    std::fs::create_dir(&blocker).unwrap();
                    std::fs::write(blocker.join("keep"), "keep").unwrap();
                }
            });
            let result = call(
                dir.path(),
                "rename_project",
                json!({"project": source_project, "new_name": "new"}),
            )
            .await;
            let body = body(&result);
            let error = &body["error"];
            assert_eq!(error["kind"], "plan_blocked", "{body}");
            assert_eq!(error["operation"], "rename_project");
            let reason = error["reasons"][0].as_str().unwrap();
            let failed_on = format!("Rename failed on {} (", blocker.display());
            assert!(reason.starts_with(&failed_on), "{reason}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .ends_with("; rolled back, nothing was changed."),
                "{body}"
            );
            assert_eq!(std::fs::read_to_string(source_project).unwrap(), PROJECT);
            assert_eq!(
                std::fs::read_to_string(source_schematic).unwrap(),
                SCHEMATIC
            );
            assert!(!dir.path().join("new.kicad_pro").exists());
            assert_eq!(
                std::fs::read_to_string(blocker.join("keep")).unwrap(),
                "keep"
            );
            assert_eq!(dir.path().read_dir().unwrap().count(), 3);
        }

        #[tokio::test]
        async fn viewer_service_cannot_start() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("ecc83_multiunit.kicad_sch");
            std::fs::write(&path, SCHEMATIC).unwrap();

            let result = call(
                dir.path(),
                "open_schematic_viewer",
                json!({"schematic": path, "open_browser": false}),
            )
            .await;
            let error = &body(&result)["error"];
            assert_eq!(error["kind"], "plan_blocked");
            assert_eq!(error["operation"], "open_schematic_viewer");
            let reason = error["reasons"][0].as_str().unwrap();
            assert!(
                reason.contains(path.file_name().unwrap().to_str().unwrap()),
                "{reason}"
            );
            assert!(reason.contains("root render failed:"), "{reason}");
            assert_eq!(std::fs::read_to_string(path).unwrap(), SCHEMATIC);
        }
    }

    // ─── Blank file templates ─────────────────────────────────────────────

    #[test]
    fn blank_kicad_pro_is_valid_json_with_name() {
        let content = blank_kicad_pro("my_board");
        let parsed: serde_json::Value = serde_json::from_str(&content).expect("valid JSON");
        assert_eq!(parsed["meta"]["filename"], "my_board.kicad_pro");
    }

    #[test]
    fn blank_kicad_sch_has_expected_header() {
        let content = blank_kicad_sch();
        assert!(content.starts_with("(kicad_sch"));
        assert!(content.contains("(lib_symbols"));
    }

    #[test]
    fn blank_kicad_sch_has_root_uuid() {
        // Without a root (uuid ...) KiCAD's netlister silently drops every
        // wire-only net (symbol instance paths can't resolve).
        let content = blank_kicad_sch();
        assert!(content.contains("(uuid \""));
        assert!(content.contains("(generator \"copperpour\")"), "{content}");
        let sch = {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("t.kicad_sch");
            std::fs::write(&path, &content).unwrap();
            copperpour_schematic_editor::Schematic::load(&path).unwrap()
        };
        let uuid = sch.uuid.expect("blank schematic must carry a root uuid");
        assert_eq!(uuid.len(), 36, "expected a v4 uuid, got '{uuid}'");
    }

    #[test]
    fn blank_kicad_pcb_declares_core_layers() {
        let content = blank_kicad_pcb();
        assert!(content.contains("\"F.Cu\""));
        assert!(content.contains("(generator \"copperpour\")"), "{content}");
        assert!(content.contains("\"B.Cu\""));
        assert!(content.contains("\"Edge.Cuts\""));
    }

    #[test]
    fn blank_kicad_pcb_uses_the_kicad_10_implicit_net_shape() {
        let content = blank_kicad_pcb();
        assert!(content.contains("(version 20260206)"));
        assert!(
            !content.contains("\n\t(net "),
            "KiCad 10 boards must not contain a legacy top-level net table"
        );
    }

    #[test]
    fn open_project_maps_a_project_file_to_its_board() {
        let requested = requested_board_path(&json!({ "path": "/work/voice.kicad_pro" }))
            .unwrap()
            .unwrap();
        assert_eq!(requested.0, "/work/voice.kicad_pro");
        assert_eq!(requested.1, PathBuf::from("/work/voice.kicad_pcb"));

        let board = requested_board_path(&json!({ "path": "/work/voice.kicad_pcb" }))
            .unwrap()
            .unwrap();
        assert_eq!(board.1, PathBuf::from("/work/voice.kicad_pcb"));
    }

    #[test]
    fn open_project_rejects_a_path_it_cannot_check_over_pcb_ipc() {
        let error = requested_board_path(&json!({ "path": "/work/voice.kicad_sch" }))
            .expect_err("schematic documents are not exposed by this IPC query");
        assert_eq!(
            extract_error_kind(&error).as_deref(),
            Some("invalid_argument")
        );
    }

    #[tokio::test]
    async fn browser_viewer_direct_handler_rejects_malformed_present_open_browser() {
        let ctx = test_ctx();
        for value in [json!(null), json!("false"), json!(0)] {
            let result = handle_open_viewer(
                &json!({"schematic":"/nonexistent/root.kicad_sch", "open_browser":value}),
                &ctx,
            )
            .await
            .unwrap();
            assert_eq!(
                extract_error_kind(&result).as_deref(),
                Some("invalid_argument")
            );
            let encoded = serde_json::to_string(&result).unwrap();
            assert!(encoded.contains("open_browser"), "{encoded}");
        }
    }

    // ─── handle_create_project ─────────────────────────────────────────────

    #[tokio::test]
    async fn create_project_writes_all_three_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let args = json!({
            "path": dir.path().to_str().unwrap(),
            "name": "widget"
        });

        let result = handle_create_project(&args, &ctx)
            .await
            .expect("handler should succeed");
        assert!(!result.is_error);

        assert!(dir.path().join("widget.kicad_pro").exists());
        assert!(dir.path().join("widget.kicad_sch").exists());
        assert!(dir.path().join("widget.kicad_pcb").exists());

        let pro_content = tokio::fs::read_to_string(dir.path().join("widget.kicad_pro"))
            .await
            .unwrap();
        let pro: serde_json::Value = serde_json::from_str(&pro_content).unwrap();
        assert_eq!(pro["meta"]["filename"], "widget.kicad_pro");
    }

    #[tokio::test]
    async fn create_project_rejects_kicad_pro_path_without_writing() {
        let ctx = test_ctx();
        for extension in ["kicad_pro", "KICAD_PRO"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let project_dir = dir.path().join("newproj");
            let project_file = project_dir.join(format!("newproj.{extension}"));
            let args = json!({
                "path": project_file.to_str().unwrap(),
                "name": "newproj"
            });

            let result = handle_create_project(&args, &ctx)
                .await
                .expect("handler should return a structured invalid argument");

            assert!(result.is_error);
            assert_eq!(
                extract_error_kind(&result).as_deref(),
                Some("invalid_argument")
            );
            let body = response_json(&result);
            assert_eq!(body["error"]["field"], "path");
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("containing directory")
                        && reason.contains("'name'")),
                "{body}"
            );
            assert!(!project_dir.exists());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn create_project_rejects_a_partially_populated_directory_without_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let existing_path = dir.path().join("widget.kicad_sch");
        tokio::fs::write(&existing_path, b"existing schematic")
            .await
            .unwrap();
        let ctx = test_ctx();
        let args = json!({
            "path": dir.path().to_str().unwrap(),
            "name": "widget"
        });

        let result = handle_create_project(&args, &ctx)
            .await
            .expect("handler should return a structured conflict");

        assert!(result.is_error);
        assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
        let body = response_json(&result);
        assert_eq!(
            body["error"]["paths"],
            json!([existing_path.display().to_string()])
        );
        assert_eq!(
            tokio::fs::read(&existing_path).await.unwrap(),
            b"existing schematic"
        );
        assert!(!dir.path().join("widget.kicad_pro").exists());
        assert!(!dir.path().join("widget.kicad_pcb").exists());
    }

    #[tokio::test]
    async fn create_project_rejects_a_completed_project_without_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let args = json!({
            "path": dir.path().to_str().unwrap(),
            "name": "widget"
        });
        handle_create_project(&args, &ctx)
            .await
            .expect("initial creation should succeed");
        let paths = [
            dir.path().join("widget.kicad_pro"),
            dir.path().join("widget.kicad_sch"),
            dir.path().join("widget.kicad_pcb"),
        ];
        let before = [
            tokio::fs::read(&paths[0]).await.unwrap(),
            tokio::fs::read(&paths[1]).await.unwrap(),
            tokio::fs::read(&paths[2]).await.unwrap(),
        ];

        let result = handle_create_project(&args, &ctx)
            .await
            .expect("repeat creation should return a conflict");

        assert!(result.is_error);
        assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
        let body = response_json(&result);
        assert_eq!(body["error"]["paths"].as_array().unwrap().len(), 3);
        for (path, original) in paths.iter().zip(before) {
            assert_eq!(tokio::fs::read(path).await.unwrap(), original);
        }
    }

    #[tokio::test]
    async fn create_project_missing_name_returns_structured_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let args = json!({ "path": dir.path().to_str().unwrap() });

        let result = handle_create_project(&args, &ctx)
            .await
            .expect("handler should return Ok even on validation failure");
        assert!(result.is_error);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
    }

    #[tokio::test]
    async fn create_project_stuck_older_journal_names_journal_and_recovery_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, "C").unwrap();
        let journal = dir.path().join(".copperpour-transaction-stuck.json");
        std::fs::write(
            &journal,
            r#"{"version":1,"id":"stuck","entries":[{"path":"notes.txt","expected":"A","replacement":"B"}]}"#,
        )
        .unwrap();

        let ctx = test_ctx();
        let args = json!({
            "path": dir.path().to_str().unwrap(),
            "name": "demo"
        });

        let result = handle_create_project(&args, &ctx)
            .await
            .expect("handler should return a structured conflict");
        assert!(result.is_error);
        assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
        let body = response_json(&result);
        let message = body["message"].as_str().unwrap();
        assert!(
            !message.contains("would replace existing path"),
            "must not claim project creation would replace unrelated path: {body}"
        );
        assert!(
            message.contains(".copperpour-transaction-stuck.json"),
            "must name the stuck journal: {body}"
        );
        assert!(
            message.contains("copperpour transaction status")
                && message.contains("copperpour transaction recover"),
            "must include recovery command: {body}"
        );
        let paths = body["error"]["paths"].as_array().unwrap();
        assert_eq!(paths.len(), 1, "{body}");
        assert!(
            paths[0]
                .as_str()
                .unwrap()
                .ends_with(".copperpour-transaction-stuck.json"),
            "conflict path should name the stuck journal, not notes.txt: {body}"
        );
        assert!(!dir.path().join("demo.kicad_pro").exists());
        assert!(!dir.path().join("demo.kicad_sch").exists());
        assert!(!dir.path().join("demo.kicad_pcb").exists());
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "C");
        assert!(journal.exists());
    }

    #[test]
    fn create_project_transaction_conflict_classification() {
        let dir = PathBuf::from("/projects/demo");
        let pro = dir.join("demo.kicad_pro");
        let journal = dir.join(".copperpour-transaction-abc.json");

        let before = map_create_project_transaction_error(SexpError::TransactionConflict {
            path: pro.clone(),
            journal: journal.clone(),
            kind: TransactionConflictKind::BeforeImage,
            reason: "content changed before the transaction committed".into(),
        })
        .expect("before-image returns structured conflict");
        assert_eq!(extract_error_kind(&before).as_deref(), Some("conflict"));
        let before_body = response_json(&before);
        assert!(
            before_body["message"]
                .as_str()
                .unwrap()
                .contains("would replace existing path(s)"),
            "{before_body}"
        );
        assert_eq!(
            before_body["error"]["paths"],
            json!([pro.display().to_string()])
        );

        let notes = dir.join("notes.txt");
        let recovery = map_create_project_transaction_error(SexpError::TransactionConflict {
            path: notes.clone(),
            journal: journal.clone(),
            kind: TransactionConflictKind::Recovery,
            reason: "content matches neither the before image nor replacement".into(),
        })
        .expect("recovery returns structured conflict");
        assert_eq!(extract_error_kind(&recovery).as_deref(), Some("conflict"));
        let recovery_body = response_json(&recovery);
        assert_eq!(
            recovery_body["error"]["paths"],
            json!([journal.display().to_string()])
        );
        assert!(
            recovery_body["message"]
                .as_str()
                .is_some_and(|m| m.contains("copperpour transaction status")
                    && m.contains("copperpour transaction recover")),
            "{recovery_body}"
        );

        let after = map_create_project_transaction_error(SexpError::TransactionConflict {
            path: pro.clone(),
            journal: journal.clone(),
            kind: TransactionConflictKind::AfterImage,
            reason: "replacement did not remain durable".into(),
        })
        .expect("after-image returns mutation_outcome_uncertain");
        assert_eq!(
            extract_error_kind(&after).as_deref(),
            Some("mutation_outcome_uncertain")
        );
        let after_body = response_json(&after);
        assert_eq!(after_body["error"]["operation"], "create_project");
        assert_eq!(after_body["error"]["path"], pro.display().to_string());
        assert!(
            after_body["message"]
                .as_str()
                .unwrap()
                .contains(".copperpour-transaction-abc.json"),
            "{after_body}"
        );
    }

    #[tokio::test]
    async fn create_project_stuck_journal_through_served_dispatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, "C").unwrap();
        let journal = dir.path().join(".copperpour-transaction-stuck.json");
        std::fs::write(
            &journal,
            r#"{"version":1,"id":"stuck","entries":[{"path":"notes.txt","expected":"A","replacement":"B"}]}"#,
        )
        .unwrap();

        let handler = crate::test_handler(crate::tools::ServerConfig {
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 142,
                "method": "tools/call",
                "params": {
                    "name": "create_project",
                    "arguments": {
                        "path": dir.path().to_str().unwrap(),
                        "name": "demo"
                    }
                }
            }))
            .await
            .expect("tools/call response");
        assert!(response.error.is_none());
        let result: CallToolResult =
            serde_json::from_value(response.result.expect("result")).unwrap();
        assert!(result.is_error);
        assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
        let body = response_json(&result);
        assert!(
            body["error"]["paths"][0]
                .as_str()
                .unwrap()
                .ends_with(".copperpour-transaction-stuck.json"),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("copperpour transaction status")
                    && m.contains("copperpour transaction recover")),
            "{body}"
        );
        assert!(!dir.path().join("demo.kicad_pro").exists());
    }

    #[tokio::test]
    async fn rename_project_stuck_journal_and_after_image_classification() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old_pro = dir.path().join("alpha.kicad_pro");
        let new_pro = dir.path().join("beta.kicad_pro");
        std::fs::write(&new_pro, "{}").unwrap();
        let journal = dir.path().join(".copperpour-transaction-stuck.json");
        let planned = vec![(old_pro.clone(), new_pro.clone())];
        let targets = planned.clone();

        // Recovery conflict rolls back renames and names the stuck journal.
        let recovery = rename_rewrite_failed(
            TransactionFailure {
                error: SexpError::TransactionConflict {
                    path: dir.path().join("notes.txt"),
                    journal: journal.clone(),
                    kind: TransactionConflictKind::Recovery,
                    reason: "content matches neither the before image nor replacement".into(),
                },
                journal: None,
            },
            dir.path(),
            &planned,
            &targets,
        )
        .expect("structured conflict");
        assert_eq!(extract_error_kind(&recovery).as_deref(), Some("conflict"));
        let rec_body = response_json(&recovery);
        assert!(
            rec_body["error"]["paths"][0]
                .as_str()
                .unwrap()
                .ends_with(".copperpour-transaction-stuck.json"),
            "{rec_body}"
        );
        assert!(
            rec_body["message"]
                .as_str()
                .is_some_and(|m| m.contains("copperpour transaction status")
                    && !m.contains("changed while rename_project was running")),
            "{rec_body}"
        );
        assert!(old_pro.exists() && !new_pro.exists());

        // A cleanup failure can name a journal that has already been removed.
        std::fs::rename(&old_pro, &new_pro).unwrap();
        let after = rename_rewrite_failed(
            TransactionFailure {
                error: SexpError::TransactionConflict {
                    path: dir.path().join("notes.txt"),
                    journal: journal.clone(),
                    kind: TransactionConflictKind::AfterImage,
                    reason: "journal directory sync failed after unlink".into(),
                },
                journal: Some(journal.clone().into_boxed_path()),
            },
            dir.path(),
            &planned,
            &targets,
        )
        .expect("structured uncertain outcome");
        assert_eq!(
            extract_error_kind(&after).as_deref(),
            Some("mutation_outcome_uncertain")
        );
        let after_body = response_json(&after);
        let message = after_body["message"].as_str().unwrap();
        assert!(message.contains("check whether journal"), "{after_body}");
        assert_eq!(after_body["error"]["path"], json!(dir.path()));
        assert!(!journal.exists());
        assert!(!old_pro.exists() && new_pro.exists());

        // Served dispatch: rename_project with a stuck journal returns conflict
        // naming the journal and recovery command, leaving files untouched.
        std::fs::rename(&new_pro, &old_pro).unwrap();
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, "C").unwrap();
        std::fs::write(
            &journal,
            r#"{"version":1,"id":"stuck","entries":[{"path":"notes.txt","expected":"A","replacement":"B"}]}"#,
        )
        .unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 143,
                "method": "tools/call",
                "params": {
                    "name": "rename_project",
                    "arguments": {
                        "project": old_pro.to_str().unwrap(),
                        "new_name": "gamma"
                    }
                }
            }))
            .await
            .expect("tools/call response");
        let result: CallToolResult =
            serde_json::from_value(response.result.expect("result")).unwrap();
        assert!(result.is_error);
        assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
        let body = response_json(&result);
        assert!(
            body["error"]["paths"][0]
                .as_str()
                .unwrap()
                .ends_with(".copperpour-transaction-stuck.json"),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("copperpour transaction status")
                    && m.contains("copperpour transaction recover")),
            "{body}"
        );
        assert!(old_pro.exists());
        assert!(!dir.path().join("gamma.kicad_pro").exists());
    }

    // ─── handle_get_project_info ───────────────────────────────────────────

    #[tokio::test]
    async fn get_project_info_reports_existing_sibling_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let create_args = json!({
            "path": dir.path().to_str().unwrap(),
            "name": "widget"
        });
        handle_create_project(&create_args, &ctx)
            .await
            .expect("setup: create_project should succeed");

        let pro_path = dir.path().join("widget.kicad_pro");
        let info_args = json!({ "path": pro_path.to_str().unwrap() });
        let result = handle_get_project_info(&info_args, &ctx)
            .await
            .expect("handler should succeed");
        assert!(!result.is_error);

        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["name"], "widget");
        assert_eq!(parsed["schematic_exists"], true);
        assert_eq!(parsed["pcb_exists"], true);
        assert_eq!(parsed["project_file_version"], 1);
        assert_eq!(parsed["schematic_generator_version"], "10.0");
        assert_eq!(parsed["pcb_generator_version"], "10.0");
        assert_eq!(parsed["kicad_version"], "10.0");
    }

    #[tokio::test]
    async fn get_project_info_does_not_claim_a_version_when_siblings_disagree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let create_args = json!({
            "path": dir.path().to_str().unwrap(),
            "name": "widget"
        });
        handle_create_project(&create_args, &ctx)
            .await
            .expect("setup: create_project should succeed");

        let pcb_path = dir.path().join("widget.kicad_pcb");
        let pcb = std::fs::read_to_string(&pcb_path).expect("read generated board");
        std::fs::write(
            &pcb_path,
            pcb.replace("generator_version \"10.0\"", "generator_version \"10.1\""),
        )
        .expect("write board with a distinct generator version");

        let pro_path = dir.path().join("widget.kicad_pro");
        let info_args = json!({ "path": pro_path.to_str().unwrap() });
        let result = handle_get_project_info(&info_args, &ctx)
            .await
            .expect("handler should succeed");
        let parsed = response_json(&result);

        assert_eq!(parsed["schematic_generator_version"], "10.0");
        assert_eq!(parsed["pcb_generator_version"], "10.1");
        assert!(parsed["kicad_version"].is_null());
    }

    #[tokio::test]
    async fn get_project_info_missing_file_returns_file_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let missing = dir.path().join("does_not_exist.kicad_pro");
        let args = json!({ "path": missing.to_str().unwrap() });

        let result = handle_get_project_info(&args, &ctx)
            .await
            .expect("handler should return Ok with a structured error body");
        assert!(result.is_error);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("file_not_found")
        );
        let body = response_json(&result);
        assert_eq!(
            body["message"],
            format!("Project file not found: {}", missing.display()),
            "{body}"
        );
    }

    #[tokio::test]
    async fn get_project_info_missing_relative_path_reports_absolute_path_checked() {
        let ctx = test_ctx();
        let relative = "esp32h2-zigbee-climatic/esp32h2-zigbee-climatic.kicad_pro";
        let args = json!({ "path": relative });

        let result = handle_get_project_info(&args, &ctx)
            .await
            .expect("handler should return Ok with a structured error body");
        assert!(result.is_error);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("file_not_found")
        );
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text,
            other => panic!("expected text content, got {other:?}"),
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["path"], relative);
        let expected_absolute = std::env::current_dir()
            .unwrap()
            .join(relative)
            .display()
            .to_string();
        assert_eq!(body["error"]["absolute_path"], expected_absolute);
    }

    #[tokio::test]
    async fn get_project_info_missing_absolute_path_reports_absolute_path_checked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let missing = dir.path().join("does_not_exist.kicad_pro");
        let path_str = missing.display().to_string();
        let args = json!({ "path": path_str });

        let result = handle_get_project_info(&args, &ctx)
            .await
            .expect("handler should return Ok with a structured error body");
        assert!(result.is_error);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("file_not_found")
        );
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text,
            other => panic!("expected text content, got {other:?}"),
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["path"], path_str);
        assert_eq!(body["error"]["absolute_path"], path_str);
    }

    #[tokio::test]
    async fn get_project_info_bom_prefixed_project_file_reports_its_version() {
        /// KiCad's own project file (meta version 3), the committed fixture the
        /// malformed variants below are derived from.
        const KICAD_PROJECT_FIXTURE: &str =
            include_str!("../../../copperpour-core/tests/fixtures/multichannel_mixer.kicad_pro");
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_ctx();
        let pro = dir.path().join("multichannel_mixer.kicad_pro");
        std::fs::write(&pro, format!("\u{feff}{KICAD_PROJECT_FIXTURE}")).unwrap();

        let result = handle_get_project_info(&json!({ "path": pro }), &ctx)
            .await
            .expect("handler should succeed");
        assert!(!result.is_error, "{result:?}");
        let body = response_json(&result);
        assert_eq!(body["name"], "multichannel_mixer", "{body}");
        assert_eq!(body["project_file_version"], 3, "{body}");
    }

    #[tokio::test]
    async fn snapshot_propagates_a_missing_pcb_artifact() {
        let dir = tempfile::tempdir().unwrap();
        // Produce the first (schematic) PDF, then report success without
        // producing the PCB PDF. This is the exact phantom-path failure #252
        // described, independent of whether a real KiCad is installed.
        let cli = crate::tools::cli::test_support::schematic_only_cli(dir.path());

        let schematic = dir.path().join("voice.kicad_sch");
        let board = dir.path().join("voice.kicad_pcb");
        std::fs::write(&schematic, "placeholder").unwrap();
        std::fs::write(&board, "placeholder").unwrap();
        let ctx = ToolContext::new(
            ServerConfig {
                kicad_cli: cli.display().to_string(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::empty()),
        );

        let error = handle_snapshot_project(
            &json!({
                "schematic": schematic.display().to_string(),
                "pcb": board.display().to_string(),
                "output_dir": dir.path().join("snapshots").display().to_string(),
                "label": "regression"
            }),
            &ctx,
        )
        .await
        .expect_err("missing PCB PDF must fail the snapshot call");
        assert!(error.to_string().contains("did not create"), "{error:#}");
        assert!(error.to_string().contains("pcb"), "{error:#}");
    }

    #[tokio::test]
    async fn open_project_reports_why_kicad_did_not_answer() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx();
        ctx.config.ipc_address =
            format!("ipc://{}", dir.path().join("no-kicad-here.sock").display());

        let result = handle_open_project(&json!({}), &ctx).await.unwrap();
        let response = response_json(&result);

        assert_eq!(response["ipc_available"], false, "{response}");
        assert_eq!(response["ipc_failure"]["kind"], "no_listener", "{response}");
        assert!(
            response["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("KiCad IPC is not reachable")),
            "{response}"
        );
    }

    #[tokio::test]
    async fn open_project_says_kicad_answered_when_it_answered_with_an_error() {
        let kicad = crate::test_support::MockIpcServer::not_ready("open-project");
        let mut ctx = test_ctx();
        ctx.config.ipc_address = kicad.address().to_string();

        let result = handle_open_project(&json!({}), &ctx).await.unwrap();
        let response = response_json(&result);

        assert_eq!(response["ipc_available"], false, "{response}");
        assert_eq!(
            response["ipc_failure"]["kind"], "request_failed",
            "{response}"
        );
        assert!(
            response["ipc_failure"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("KiCad is not ready")),
            "{response}"
        );
        assert!(
            response["ipc_failure"]["note"]
                .as_str()
                .is_some_and(|note| note.contains("modal dialog")),
            "{response}"
        );
        assert!(
            response["message"].as_str().is_some_and(
                |message| message.starts_with("The KiCad IPC request did not complete")
            ),
            "a KiCad that answered must not be reported as unreachable: {response}"
        );
    }

    /// #1467: a save KiCad did not write is refused with its cause, and no
    /// report is captured. Any other KiCad status stays a reported failure.
    #[tokio::test]
    async fn save_project_refuses_a_save_kicad_did_not_write() {
        use copperpour_ipc::proto::kiapi::common::{
            ApiResponse, ApiResponseStatus, ApiStatusCode, commands::GetOpenDocumentsResponse,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        // KiCad 10's own texts (`api_server.cpp`, `api_handler_editor.cpp`).
        let unhandled = "no handler available for request of type \
                         kiapi.common.commands.GetOpenDocuments";
        let busy = "KiCad is busy and cannot respond to API requests right now";
        let not_ready = "KiCad is not ready to reply";
        // The board closed between the lookup and the save.
        let closed = "the requested document board.kicad_pcb is not open";
        for (case, kind, cause, diagnostic, saves_sent) in [
            (
                "no listener",
                "editor_unavailable",
                "no_listener",
                "Nothing is listening",
                0,
            ),
            (
                "no pcb editor",
                "editor_unavailable",
                "no_pcb_editor_at_endpoint",
                unhandled,
                0,
            ),
            // KiCad 10 names a board never saved with an empty file name.
            (
                "untitled board",
                "ambiguous_open_board",
                "unresolved_document_identities",
                "a PCB document with an empty board filename",
                0,
            ),
            (
                "not ready",
                "editor_unavailable",
                "kicad_not_ready",
                not_ready,
                0,
            ),
            ("busy", "editor_unavailable", "kicad_api_rejection", busy, 1),
            ("closed", "handler_error", "kicad_api_rejection", closed, 1),
        ] {
            let saves = Arc::new(AtomicUsize::new(0));
            let kicad = (case != "no listener").then(|| {
                let saves = saves.clone();
                let open = vec![crate::tools::pcb_board::board_mock::board_document(
                    &board.to_string_lossy(),
                )];
                crate::test_support::MockIpcServer::spawn("save-project", move |request| {
                    let command = request.message.expect("a command").type_url;
                    let reply = |status: ApiStatusCode, error: &str, message| ApiResponse {
                        status: Some(ApiResponseStatus {
                            status: status as i32,
                            error_message: error.to_string(),
                        }),
                        header: None,
                        message,
                    };
                    if command.ends_with("SaveDocument") {
                        saves.fetch_add(1, Ordering::SeqCst);
                        return if case == "closed" {
                            reply(ApiStatusCode::AsBadRequest, closed, None)
                        } else {
                            reply(ApiStatusCode::AsBusy, busy, None)
                        };
                    }
                    assert!(command.ends_with("GetOpenDocuments"), "{case}: {command}");
                    if case == "no pcb editor" {
                        return reply(ApiStatusCode::AsUnhandled, unhandled, None);
                    }
                    if case == "not ready" {
                        return reply(ApiStatusCode::AsNotReady, not_ready, None);
                    }
                    let documents = if case == "untitled board" {
                        vec![crate::tools::pcb_board::board_mock::board_document("")]
                    } else {
                        open.clone()
                    };
                    reply(
                        ApiStatusCode::AsOk,
                        "",
                        Some(copperpour_ipc::builders::pack_any(
                            &GetOpenDocumentsResponse { documents },
                            "kiapi.common.commands.GetOpenDocumentsResponse",
                        )),
                    )
                })
            });
            let address = kicad.as_ref().map_or_else(
                || format!("ipc://{}", dir.path().join("no-kicad-here.sock").display()),
                |kicad| kicad.address().to_string(),
            );
            let handler = crate::test_handler(ServerConfig {
                ipc_address: address,
                auto_load_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

            let result =
                crate::test_support::served_call(&handler, "save_project", json!({})).await;
            assert!(result.is_error, "{case}: {result:?}");
            let body = response_json(&result);
            assert_eq!(body["error"]["kind"], kind, "{case}: {body}");
            assert_eq!(body["recovery"]["cause"], cause, "{case}: {body}");
            let reported = kind == "handler_error";
            assert_eq!(
                body["recovery"]["mutation_outcome"],
                if reported { "unknown" } else { "none" },
                "{case}: {body}"
            );
            assert!(
                body["message"].as_str().unwrap().contains(diagnostic),
                "{case}: {body}"
            );
            if let Some(status) = match case {
                "no pcb editor" => Some("AS_UNHANDLED"),
                "not ready" => Some("AS_NOT_READY"),
                "busy" => Some("AS_BUSY"),
                "closed" => Some("AS_BAD_REQUEST"),
                _ => None,
            } {
                assert_eq!(
                    body["recovery"]["evidence"]["status"], status,
                    "{case}: {body}"
                );
            }
            assert_eq!(saves.load(Ordering::SeqCst), saves_sent, "{case}");
            assert_eq!(reporter.captured().len(), usize::from(reported), "{case}");
        }
    }

    #[test]
    fn the_open_project_headline_follows_the_failure_kind() {
        use copperpour_ipc::{PingOutcome, UnreachableReason};
        let unreachable = |reason| PingOutcome::Unreachable {
            reason,
            message: String::new(),
        };
        assert!(
            unanswered_message(&unreachable(UnreachableReason::AccessDenied))
                .contains("same operating-system user")
        );
        assert!(
            unanswered_message(&unreachable(UnreachableReason::HandshakeFailed))
                .contains("probably not KiCad")
        );
        assert!(
            unanswered_message(&PingOutcome::RequestFailed {
                message: String::new(),
                status: None,
            })
            .contains("did not complete")
        );
        for reason in [
            UnreachableReason::NotConfigured,
            UnreachableReason::NoListener,
            UnreachableReason::TransportError,
        ] {
            assert!(
                unanswered_message(&unreachable(reason)).starts_with("KiCad IPC is not reachable")
            );
        }
    }

    use copperpour_tool_api::test_support::result_json as response_json;
}

// ─── rename_project ──────────────────────────────────────────────────────────

/// Project files that carry the project name, in the order they are renamed.
const PROJECT_EXTS: [&str; 4] = ["kicad_pro", "kicad_sch", "kicad_pcb", "kicad_prl"];

/// The custom rules. KiCad loads `<board>.kicad_dru` by name and says nothing
/// when there is none, so a rename that leaves the file behind stops applying
/// the rules. It is renamed with the rest but never rewritten: a quoted project
/// name in the user's rules can mean anything.
const RULES_EXT: &str = "kicad_dru";

/// Every other `.kicad_sch` in the project directory — the child sheets.
///
/// A hierarchical design keeps each sheet in its own file, and **every one of
/// them** stores `(project "NAME"` on its symbol instances: KiCad's own
/// `complex_hierarchy` demo has 46 of them in `ampli_ht.kicad_sch` alone,
/// which is not named after the project and so is never renamed. Rewriting
/// only the root sheet leaves those pointing at the old name, and KiCad reads
/// their symbols as unannotated — the exact failure this tool exists to
/// prevent, moved from the root sheet to the children.
///
/// Child sheets are rewritten in place; they are not renamed, since their
/// names are referenced by `(sheet … (property "Sheetfile" …))` entries.
fn sibling_sheets(
    dir: &std::path::Path,
    already: &[std::path::PathBuf],
) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sheets: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("kicad_sch"))
        .filter(|p| !already.contains(p))
        .collect();
    // Directory order is filesystem-defined; a stable report beats a shuffled one.
    sheets.sort();
    sheets
}

/// Rewrite the project name only where it is structurally meaningful.
///
/// A blind `text.replace(old, new)` corrupts unrelated content, and the blast
/// radius scales with how ordinary the name is: a project called `led` would
/// rewrite the footprint `LED_THT:LED_D3.0mm`, a net named `LED_LIGHT` and
/// every value containing the substring, silently, across the whole board and
/// schematic.
///
/// Every real occurrence is quoted, and the two file families need different
/// care:
///
/// - `.kicad_sch` / `.kicad_pcb` hold user content, so only `(project "NAME"`
///   is touched — the key symbol instances hang their annotation off. Getting
///   this wrong is what makes KiCad treat the design as unannotated.
/// - `.kicad_pro` / `.kicad_prl` are settings/metadata with no netlist in
///   them, so quoted whole-string matches and `NAME.kicad_*` filenames are
///   safe there.
fn rewrite_project_references(text: &str, old: &str, new: &str, sexp: bool) -> (String, usize) {
    let mut out = text.to_string();
    let mut hits = 0usize;

    let swap = |out: &mut String, hits: &mut usize, from: &str, to: &str| {
        if from != to {
            let n = out.matches(from).count();
            if n > 0 {
                *hits += n;
                *out = out.replace(from, to);
            }
        }
    };

    if sexp {
        // The annotation key, and nothing else.
        swap(
            &mut out,
            &mut hits,
            &format!("(project \"{old}\""),
            &format!("(project \"{new}\""),
        );
    } else {
        for ext in PROJECT_EXTS {
            swap(
                &mut out,
                &mut hits,
                &format!("\"{old}.{ext}\""),
                &format!("\"{new}.{ext}\""),
            );
        }
        // Bare quoted name: the `name` field and the root sheet entry.
        swap(
            &mut out,
            &mut hits,
            &format!("\"{old}\""),
            &format!("\"{new}\""),
        );
    }

    (out, hits)
}

/// `rename_project` stopped with the project in a state it could not prove.
fn rename_uncertain(path: &Path, reason: String) -> CallToolResult {
    let path = path.display().to_string();
    let message = format!(
        "rename_project did not finish cleanly. {reason} Inspect '{path}' before retrying."
    );
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: "rename_project".to_owned(),
            path,
            reason,
        },
        message,
    )
}

/// Undo `done` renames, last first, returning the ones that failed.
fn undo_renames(done: &[(PathBuf, PathBuf)]) -> Vec<String> {
    done.iter()
        .rev()
        .filter_map(|(from, to)| {
            std::fs::rename(to, from)
                .err()
                .map(|e| format!("{} back to {}: {e}", to.display(), from.display()))
        })
        .collect()
}

fn renames_not_undone(dir: &Path, cause: String, failures: Vec<String>) -> CallToolResult {
    rename_uncertain(
        dir,
        format!(
            "{cause}, and undoing the renames failed ({}).",
            failures.join("; ")
        ),
    )
}

/// Report a failed rewrite of the renamed set, undoing the renames when the
/// transaction touched nothing.
fn rename_rewrite_failed(
    failure: TransactionFailure,
    dir: &Path,
    planned_files: &[(PathBuf, PathBuf)],
    targets: &[(PathBuf, PathBuf)],
) -> anyhow::Result<CallToolResult> {
    // A retained journal can name the new paths, and some writes may have applied.
    if let Some(journal) = failure.journal {
        return Ok(rename_uncertain(
            dir,
            format!(
                "The files were renamed, but the file transaction stopped ({}). Some journaled \
                 writes may have applied. The renames were not undone. Inspect the affected files \
                 and run `copperpour transaction status` to check whether journal '{}' remains.",
                failure.error,
                copperpour_sexp::paths::display_path(&journal)
            ),
        ));
    }
    let failures = undo_renames(planned_files);
    if !failures.is_empty() {
        return Ok(renames_not_undone(
            dir,
            format!(
                "Rewriting project references was refused ({})",
                failure.error
            ),
            failures,
        ));
    }
    // The transaction names a target by its new, canonical path; after the
    // rollback the caller's file is its source.
    let on_disk = |path: &Path| {
        targets
            .iter()
            .find(|(_, target)| target.file_name() == path.file_name())
            .map_or_else(|| path.to_path_buf(), |(source, _)| source.clone())
    };
    match failure.error {
        SexpError::Conflict { path }
        | SexpError::TransactionConflict {
            path,
            kind: TransactionConflictKind::BeforeImage,
            ..
        } => {
            let path = on_disk(&path);
            Ok(CallToolResult::error_kind(
                ToolErrorKind::Conflict {
                    paths: vec![path.display().to_string()],
                },
                format!(
                    "{} changed while rename_project was running; rolled back, nothing was \
                     changed. Retry the rename.",
                    path.display()
                ),
            ))
        }
        SexpError::TransactionConflict {
            path,
            journal,
            kind: TransactionConflictKind::Recovery,
            ..
        } => Ok(crate::tools::stuck_transaction_journal_result(
            &journal,
            &path,
            "rename_project",
        )),
        SexpError::TransactionConflict {
            path,
            journal,
            kind: TransactionConflictKind::AfterImage,
            ..
        } => Ok(crate::tools::transaction_after_image_result(
            &journal,
            &path,
            "rename_project",
        )),
        // Dispatch classifies a KiCad lock, as it does the one checked
        // before the renames.
        SexpError::KiCadEditorLocked {
            path,
            lock_path,
            inspection_error,
        } => Err(SexpError::KiCadEditorLocked {
            path: on_disk(&path),
            lock_path,
            inspection_error,
        }
        .into()),
        other => Err(other.into()),
    }
}

async fn handle_rename_project(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let pro_path = get_path(args, "project")?;
    let new_name = match require_str(args, "new_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let dry_run = args
        .get("dry_run")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let rename_dir = args
        .get("rename_directory")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    if !pro_path.exists() {
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::file_not_found(&pro_path),
            format!("Project file not found: {}", pro_path.display()),
        ));
    }
    let Some(dir) = pro_path
        .parent()
        .map(|_| copperpour_sexp::writer::parent_directory(&pro_path).to_path_buf())
    else {
        return Ok(invalid_arg(
            "project",
            "project path has no parent directory",
        ));
    };
    let Some(old_name) = pro_path.file_stem().and_then(|s| s.to_str()) else {
        return Ok(invalid_arg("project", "project path has no file stem"));
    };
    let old_name = old_name.to_string();

    if new_name == old_name {
        return Ok(CallToolResult::json(&json!({
            "renamed": false, "note": "new_name matches the current name"
        })));
    }
    // A name with a path separator would move the project, not rename it.
    if new_name.contains('/') || new_name.contains('\\') {
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "new_name".to_string(),
                reason: "must be a bare name, not a path".to_string(),
            },
            "new_name must not contain a path separator.",
        ));
    }

    let mut planned_files = Vec::new();
    let mut collisions = Vec::new();
    let board_moves = dir.join(format!("{old_name}.kicad_pcb")).exists();
    for ext in PROJECT_EXTS.into_iter().chain([RULES_EXT]) {
        let from = dir.join(format!("{old_name}.{ext}"));
        let present = from.exists();
        // Rules already at the new name would start to apply to a board moved
        // there, so they are a collision even with none of our own to rename.
        if !present && !(board_moves && ext == RULES_EXT) {
            continue;
        }
        let to = dir.join(format!("{new_name}.{ext}"));
        // Not `exists()`: it follows a dangling link to nothing, and the
        // rename would then replace the link (#1087).
        if std::fs::symlink_metadata(&to).is_ok() {
            collisions.push(to.display().to_string());
        }
        if present {
            planned_files.push((from, to));
        }
    }
    // The auto-backup folder and, on request, the directory are named after
    // the project too. Their destinations are checked with the files: once
    // the files move, a clash could no longer be refused cleanly.
    let backups_from = dir.join(format!("{old_name}-backups"));
    let backups_to = backups_from
        .is_dir()
        .then(|| dir.join(format!("{new_name}-backups")));
    let new_dir = dir
        .parent()
        .filter(|_| {
            rename_dir && dir.file_name().and_then(|s| s.to_str()) == Some(old_name.as_str())
        })
        .map(|parent| parent.join(&new_name));
    for to in backups_to.iter().chain(&new_dir) {
        if std::fs::symlink_metadata(to).is_ok() {
            collisions.push(to.display().to_string());
        }
    }
    if !collisions.is_empty() {
        let message = format!(
            "Refusing to rename: these targets already exist: {}",
            collisions.join(", ")
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict { paths: collisions },
            message,
        ));
    }

    // Rewriting content is what keeps annotations attached: each symbol
    // instance in the schematic stores `(project "NAME"`, and the .kicad_pro
    // and .kicad_prl embed their own filenames. A hierarchical design keeps
    // that key in every sheet file, and the children are never renamed, so
    // rewriting only the root would de-annotate them.
    let sources: Vec<PathBuf> = planned_files.iter().map(|(from, _)| from.clone()).collect();
    let mut targets: Vec<(PathBuf, PathBuf)> = planned_files
        .iter()
        .filter(|(from, _)| from.extension().is_none_or(|ext| ext != RULES_EXT))
        .cloned()
        .collect();
    targets.extend(
        sibling_sheets(&dir, &sources)
            .into_iter()
            .map(|sheet| (sheet.clone(), sheet)),
    );

    if !dry_run {
        // Settle a journal an earlier call left before anything is read or
        // moved: one naming an old path would fail against the renamed set.
        copperpour_sexp::recover_file_transactions(&dir)?;
        // KiCad locks a document under the name it opened. Once the files
        // move, its next save recreates the old name and is lost to the
        // renamed project, so its lock is checked while that name still holds.
        for (source, _) in &targets {
            copperpour_sexp::writer::ensure_kicad_design_document_is_closed(source)?;
        }
    }

    // Every file is read before anything moves, and each is replaced below
    // only if it still holds what was read here (#851).
    let mut rewritten = Vec::new();
    let mut rewritten_paths = Vec::new();
    let mut transitions = Vec::new();
    for (source, target) in &targets {
        let sexp = matches!(
            source.extension().and_then(|s| s.to_str()),
            Some("kicad_sch" | "kicad_pcb")
        );
        let text = if dry_run {
            std::fs::read_to_string(source).unwrap_or_default()
        } else {
            copperpour_sexp::read_consistent(source)?
        };
        let (updated, hits) = rewrite_project_references(&text, &old_name, &new_name, sexp);
        if dry_run || hits > 0 {
            rewritten.push(json!({
                "file": target.file_name().and_then(|s| s.to_str()).unwrap_or_default(),
                "references_updated": hits,
            }));
        }
        if !dry_run && hits > 0 {
            rewritten_paths.push(target.display().to_string());
            transitions.push(FileTransition::replace(target, text, updated));
        }
    }

    if !dry_run {
        #[cfg(test)]
        rename_rewrite_hook::run_before_renames(&dir);
        // Rename the set, undoing what landed if one fails: a half-renamed
        // project is one KiCad cannot open at all.
        for (i, (from, to)) in planned_files.iter().enumerate() {
            if let Err(e) = std::fs::rename(from, to) {
                let failures = undo_renames(&planned_files[..i]);
                if !failures.is_empty() {
                    return Ok(renames_not_undone(
                        &dir,
                        format!("Rename failed on {} ({e})", to.display()),
                        failures,
                    ));
                }
                let reason = format!("Rename failed on {} ({e})", to.display());
                let message = format!("{reason}; rolled back, nothing was changed.");
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::PlanBlocked {
                        operation: "rename_project".to_string(),
                        reasons: vec![reason],
                    },
                    message,
                ));
            }
        }

        #[cfg(test)]
        rename_rewrite_hook::run(&dir);
        if !transitions.is_empty()
            && let Err(failure) = try_commit_file_transaction(&dir, transitions)
        {
            return rename_rewrite_failed(failure, &dir, &planned_files, &targets);
        }
    }

    // The files have moved and been rewritten; a folder rename failing now
    // must say what was done and what was not, rather than read as a refusal.
    if !dry_run {
        let folders: Vec<(&Path, &Path)> = backups_to
            .iter()
            .map(|to| (backups_from.as_path(), to.as_path()))
            .chain(new_dir.iter().map(|to| (dir.as_path(), to.as_path())))
            .collect();
        let describe =
            |(from, to): (&Path, &Path)| format!("{} to {}", from.display(), to.display());
        for (i, &(from, to)) in folders.iter().enumerate() {
            if let Err(e) = std::fs::rename(from, to) {
                let renamed: Vec<String> = planned_files
                    .iter()
                    .map(|(from, to)| describe((from.as_path(), to.as_path())))
                    .chain(folders[..i].iter().copied().map(describe))
                    .collect();
                let mut reason = format!(
                    "Renamed {}, and rewrote project references in [{}], but renaming {} \
                     failed ({e}).",
                    renamed.join(", "),
                    rewritten_paths.join(", "),
                    describe((from, to))
                );
                let skipped: Vec<String> = folders[i + 1..].iter().copied().map(describe).collect();
                if !skipped.is_empty() {
                    reason.push_str(&format!(
                        " Renaming {} was not attempted.",
                        skipped.join(", ")
                    ));
                }
                reason.push_str(" Nothing was undone.");
                return Ok(rename_uncertain(&dir, reason));
            }
        }
    }
    let backups = json!(
        backups_to
            .as_ref()
            .and_then(|to| to.file_name())
            .and_then(|s| s.to_str())
    );
    let directory = json!(new_dir.as_ref().map(|d| d.display().to_string()));

    Ok(CallToolResult::json(&json!({
        "dry_run": dry_run,
        "old_name": old_name,
        "new_name": new_name,
        "files": planned_files.iter()
            .map(|(f, t)| json!({
                "from": f.file_name().and_then(|s| s.to_str()),
                "to": t.file_name().and_then(|s| s.to_str())
            }))
            .collect::<Vec<_>>(),
        "content_rewrites": rewritten,
        "backups_folder": backups,
        "directory": directory,
    })))
}

/// Runs a test's edit between the renames and the rewrite, where KiCad or
/// another writer could save one of the files, or after the checks and before
/// the first rename, where another writer could take a destination.
#[cfg(test)]
mod rename_rewrite_hook {
    use std::cell::RefCell;
    use std::path::Path;

    type Hook = Box<dyn FnOnce(&Path)>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = RefCell::new(None);
        static BEFORE_RENAMES: RefCell<Option<Hook>> = RefCell::new(None);
    }

    pub(super) fn set_before_renames(hook: impl FnOnce(&Path) + 'static) {
        BEFORE_RENAMES.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn run_before_renames(dir: &Path) {
        if let Some(hook) = BEFORE_RENAMES.with(|slot| slot.borrow_mut().take()) {
            hook(dir);
        }
    }

    pub(super) fn set(hook: impl FnOnce(&Path) + 'static) {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn armed() -> bool {
        HOOK.with(|slot| slot.borrow().is_some())
    }

    pub(super) fn run(dir: &Path) {
        if let Some(hook) = HOOK.with(|slot| slot.borrow_mut().take()) {
            hook(dir);
        }
    }
}

#[cfg(test)]
mod rename_rewrite_tests {
    use super::rewrite_project_references;

    /// The corruption this guards against. A project named `led` used to have
    /// every occurrence of that substring rewritten across the schematic —
    /// footprints, net names, values — because the rewrite was a bare
    /// `text.replace(old, new)`.
    #[test]
    fn an_ordinary_name_does_not_eat_unrelated_content() {
        let sch = r#"(kicad_sch
	(symbol (lib_id "Device:LED")
		(property "Footprint" "LED_THT:LED_D3.0mm")
		(property "Value" "led")
	)
	(label "LED_LIGHT" (at 10 20 0))
	(instances
		(project "led"
			(path "/abc" (reference "D1") (unit 1))
		)
	)
)
"#;
        let (out, hits) = rewrite_project_references(sch, "led", "dro", true);
        assert_eq!(hits, 1, "only the (project …) key should match");
        assert!(out.contains(r#"(project "dro""#));
        // Everything else survives untouched.
        assert!(out.contains(r#""LED_THT:LED_D3.0mm""#));
        assert!(out.contains(r#"(property "Value" "led")"#));
        assert!(out.contains(r#"(label "LED_LIGHT""#));
        assert!(out.contains(r#"(lib_id "Device:LED")"#));
    }

    #[test]
    fn sexp_files_rewrite_the_annotation_key() {
        let sch = "(instances\n\t(project \"old name\"\n\t\t(path \"/x\")\n\t)\n)\n";
        let (out, hits) = rewrite_project_references(sch, "old name", "new name", true);
        assert_eq!(hits, 1);
        assert!(out.contains("(project \"new name\""));
        assert!(!out.contains("old name"));
    }

    /// Settings files carry the name as a bare quoted string and inside
    /// `NAME.kicad_*` filenames; both must move or KiCad reopens the old paths.
    #[test]
    fn settings_files_rewrite_names_and_filenames() {
        let pro = r#"{
  "meta": { "filename": "old.kicad_pro" },
  "sheets": [ [ "uuid-1", "old" ] ],
  "schematic": { "filename": "old.kicad_sch" },
  "board": { "filename": "old.kicad_pcb" },
  "name": "old"
}
"#;
        let (out, hits) = rewrite_project_references(pro, "old", "new", false);
        assert!(hits >= 5, "expected every quoted form to move, got {hits}");
        for want in [
            "\"new.kicad_pro\"",
            "\"new.kicad_sch\"",
            "\"new.kicad_pcb\"",
            "\"uuid-1\", \"new\"",
            "\"name\": \"new\"",
        ] {
            assert!(out.contains(want), "missing {want} in:\n{out}");
        }
        assert!(!out.contains("\"old"), "an old reference survived:\n{out}");
    }

    /// A settings file must not have unrelated *unquoted* text touched, and a
    /// schematic must not have its quoted values touched at all.
    #[test]
    fn no_partial_word_matches() {
        let sch = "(property \"Value\" \"prototype\")\n(project \"proto\"\n";
        let (out, hits) = rewrite_project_references(sch, "proto", "final", true);
        assert_eq!(hits, 1);
        assert!(out.contains("\"prototype\""), "substring was eaten: {out}");
        assert!(out.contains("(project \"final\""));
    }

    #[test]
    fn a_no_op_rename_changes_nothing() {
        let sch = "(project \"same\"\n";
        let (out, hits) = rewrite_project_references(sch, "same", "same", true);
        assert_eq!(hits, 0);
        assert_eq!(out, sch);
    }
}

/// A hierarchical project keeps each sheet in its own file, and every one of
/// them stores `(project "NAME"` on its symbol instances. Only the root sheet
/// is named after the project, so a rename that rewrites just the renamed set
/// leaves every child sheet pointing at the old name — KiCad then reads those
/// symbols as unannotated, which is the failure this tool exists to prevent.
#[cfg(test)]
mod rename_hierarchy_tests {
    use super::*;

    use copperpour_tool_api::test_support::test_ctx;

    /// Root sheet + one child, shaped like KiCad's `complex_hierarchy` demo:
    /// the child is not named after the project and carries its own
    /// `(project …)` instances.
    fn hierarchy(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let pro = dir.join(format!("{name}.kicad_pro"));
        std::fs::write(
            &pro,
            format!("{{\n  \"meta\": {{\n    \"filename\": \"{name}.kicad_pro\"\n  }},\n  \"sheets\": []\n}}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join(format!("{name}.kicad_sch")),
            format!("(kicad_sch\n\t(uuid \"root\")\n\t(sheet\n\t\t(property \"Sheetfile\" \"ampli.kicad_sch\")\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(instances\n\t\t\t(project \"{name}\"\n\t\t\t\t(path \"/root\" (reference \"R1\") (unit 1))\n\t\t\t)\n\t\t)\n\t)\n)\n"),
        )
        .unwrap();
        // The child sheet: never renamed, and full of project references.
        std::fs::write(
            dir.join("ampli.kicad_sch"),
            format!("(kicad_sch\n\t(uuid \"child\")\n\t(symbol\n\t\t(lib_id \"Device:C\")\n\t\t(instances\n\t\t\t(project \"{name}\"\n\t\t\t\t(path \"/root/child\" (reference \"C1\") (unit 1))\n\t\t\t)\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(instances\n\t\t\t(project \"{name}\"\n\t\t\t\t(path \"/root/child\" (reference \"R9\") (unit 1))\n\t\t\t)\n\t\t)\n\t)\n)\n"),
        )
        .unwrap();
        pro
    }

    pub(super) use copperpour_tool_api::test_support::result_json as body;

    #[tokio::test]
    async fn renaming_rewrites_child_sheets_too() {
        let dir = tempfile::tempdir().unwrap();
        let pro = hierarchy(dir.path(), "oldproj");

        let result = handle_rename_project(
            &json!({ "project": pro.to_str().unwrap(), "new_name": "newproj" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        // The child keeps its filename and gains the new project name.
        let child = std::fs::read_to_string(dir.path().join("ampli.kicad_sch")).unwrap();
        assert_eq!(
            child.matches("(project \"newproj\"").count(),
            2,
            "every child instance must follow the rename:\n{child}"
        );
        assert!(
            !child.contains("oldproj"),
            "no stale project reference may survive:\n{child}"
        );
        let root = std::fs::read_to_string(dir.path().join("newproj.kicad_sch")).unwrap();
        assert!(root.contains("(project \"newproj\""), "{root}");
        // The child sheet is referenced by name, so it must NOT be renamed.
        assert!(dir.path().join("ampli.kicad_sch").exists());
        assert!(root.contains("\"ampli.kicad_sch\""), "{root}");

        let reported: Vec<String> = body(&result)["content_rewrites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["file"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(
            reported.iter().any(|f| f == "ampli.kicad_sch"),
            "the child sheet must be reported: {reported:?}"
        );
    }

    /// dry_run must preview the child sheets too, and write nothing.
    #[tokio::test]
    async fn dry_run_previews_child_sheets_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let pro = hierarchy(dir.path(), "oldproj");
        let before = std::fs::read_to_string(dir.path().join("ampli.kicad_sch")).unwrap();

        let result = handle_rename_project(
            &json!({ "project": pro.to_str().unwrap(), "new_name": "newproj",
                     "dry_run": true }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let entry = body(&result)["content_rewrites"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["file"] == "ampli.kicad_sch")
            .cloned()
            .unwrap_or_else(|| panic!("child sheet missing from the preview: {:?}", body(&result)));
        assert_eq!(entry["references_updated"], json!(2), "{entry}");

        assert_eq!(
            std::fs::read_to_string(dir.path().join("ampli.kicad_sch")).unwrap(),
            before,
            "dry_run must not write"
        );
        assert!(pro.exists(), "dry_run must not rename");
    }
}

/// `rename_project` against KiCad 10.0.5's own `multichannel` demo (root,
/// child sheet and project file, verbatim; see
/// `tests/fixtures/annotate_duplicates.README.md`). Each file must be replaced
/// only if it still holds what the rename read (#851).
#[cfg(test)]
mod rename_revision_tests {
    use super::rename_hierarchy_tests::body;
    use super::*;
    use crate::tools::ServerConfig;

    const ROOT: &str =
        include_str!("../../../copperpour-core/tests/fixtures/multichannel_mixer.kicad_sch");
    const CHILD: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/multichannel_channel_strip.kicad_sch"
    );
    const PRO: &str =
        include_str!("../../../copperpour-core/tests/fixtures/multichannel_mixer.kicad_pro");

    fn project(dir: &Path) -> PathBuf {
        std::fs::write(dir.join("multichannel_mixer.kicad_sch"), ROOT).unwrap();
        std::fs::write(dir.join("multichannel_channel_strip.kicad_sch"), CHILD).unwrap();
        let pro = dir.join("multichannel_mixer.kicad_pro");
        std::fs::write(&pro, PRO).unwrap();
        pro
    }

    async fn rename(pro: &Path) -> CallToolResult {
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 851, "method": "tools/call",
                "params": { "name": "rename_project", "arguments": {
                    "project": pro.to_string_lossy(), "new_name": "mixer"
                }}
            }))
            .await
            .expect("tools/call receives a response");
        assert!(response.error.is_none(), "tool errors are MCP results");
        serde_json::from_value(response.result.expect("a result")).expect("an MCP result")
    }

    /// Rename with `hook` run between the renames and the rewrite.
    async fn rename_with_hook(pro: &Path, hook: impl FnOnce(&Path) + 'static) -> CallToolResult {
        rename_rewrite_hook::set(hook);
        let result = rename(pro).await;
        assert!(
            !rename_rewrite_hook::armed(),
            "the rewrite path skipped the hook"
        );
        result
    }

    /// A refusal names the file as it is on disk after the rollback.
    fn assert_conflict_on(result: &CallToolResult, path: &Path) {
        assert!(result.is_error, "{:?}", body(result));
        let error = &body(result)["error"];
        assert_eq!(error["kind"], "conflict", "{error}");
        assert_eq!(
            error["paths"],
            json!([path.display().to_string()]),
            "{error}"
        );
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// Counts of `(project "multichannel_mixer"` in KiCad's files: the root
    /// sheet has 29, the child 36.
    #[tokio::test]
    async fn a_rename_rewrites_every_reference_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());

        let result = rename(&pro).await;
        assert!(!result.is_error, "{:?}", body(&result));

        let root = read(&dir.path().join("mixer.kicad_sch"));
        let child = read(&dir.path().join("multichannel_channel_strip.kicad_sch"));
        assert_eq!(root.matches("(project \"mixer\"").count(), 29);
        assert_eq!(child.matches("(project \"mixer\"").count(), 36);
        let restore =
            |text: &str| text.replace("(project \"mixer\"", "(project \"multichannel_mixer\"");
        assert_eq!(restore(&root), ROOT, "only project keys may change");
        assert_eq!(restore(&child), CHILD, "only project keys may change");
        assert!(!dir.path().join("multichannel_mixer.kicad_sch").exists());
        assert!(
            copperpour_sexp::inspect_file_transactions(dir.path())
                .unwrap()
                .is_empty(),
            "a committed rename leaves no journal"
        );
    }

    /// The child sheet keeps its name, so KiCad saving it mid-rename is the
    /// plainest form of the lost edit.
    #[tokio::test]
    async fn a_child_sheet_saved_mid_rename_is_kept_and_the_rename_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let child_path = dir.path().join("multichannel_channel_strip.kicad_sch");
        let saved = CHILD.replace("(property \"Value\" \"CH1\"", "(property \"Value\" \"CH9\"");
        assert_ne!(saved, CHILD);
        let result = rename_with_hook(&pro, {
            let child_path = child_path.clone();
            let saved = saved.clone();
            move |_| std::fs::write(&child_path, saved).unwrap()
        })
        .await;
        assert_conflict_on(&result, &child_path);

        assert_eq!(read(&child_path), saved, "the save KiCad made must survive");
        assert_eq!(read(&dir.path().join("multichannel_mixer.kicad_sch")), ROOT);
        assert_eq!(read(&pro), PRO);
        assert!(!dir.path().join("mixer.kicad_sch").exists());
        assert!(!dir.path().join("mixer.kicad_pro").exists());
    }

    /// A save to the root lands under its new name, and must follow it back.
    #[tokio::test]
    async fn a_root_sheet_saved_mid_rename_is_kept_under_its_old_name() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let saved = format!("{ROOT}\r\n");
        let result = rename_with_hook(&pro, {
            let saved = saved.clone();
            move |dir| std::fs::write(dir.join("mixer.kicad_sch"), saved).unwrap()
        })
        .await;
        assert_conflict_on(&result, &dir.path().join("multichannel_mixer.kicad_sch"));

        assert_eq!(
            read(&dir.path().join("multichannel_mixer.kicad_sch")),
            saved
        );
        assert_eq!(
            read(&dir.path().join("multichannel_channel_strip.kicad_sch")),
            CHILD
        );
        assert_eq!(read(&pro), PRO);
        assert!(!dir.path().join("mixer.kicad_sch").exists());
    }

    /// KiCad opening the renamed root before the rewrite is refused too, and
    /// the renames are undone.
    #[tokio::test]
    async fn a_sheet_kicad_opens_mid_rename_rolls_the_rename_back() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let result = rename_with_hook(&pro, |dir| {
            std::fs::write(dir.join("~mixer.kicad_sch.lck"), "user\nhost\n").unwrap()
        })
        .await;
        assert_conflict_on(&result, &dir.path().join("multichannel_mixer.kicad_sch"));

        assert_eq!(read(&dir.path().join("multichannel_mixer.kicad_sch")), ROOT);
        assert_eq!(
            read(&dir.path().join("multichannel_channel_strip.kicad_sch")),
            CHILD
        );
        assert_eq!(read(&pro), PRO);
        assert!(!dir.path().join("mixer.kicad_sch").exists());
    }

    /// KiCad holding the project under its old name is refused before
    /// anything moves: its next save would recreate that name.
    #[tokio::test]
    async fn a_project_open_in_kicad_is_not_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let root = dir.path().join("multichannel_mixer.kicad_sch");
        std::fs::write(
            dir.path().join("~multichannel_mixer.kicad_sch.lck"),
            "user\nhost\n",
        )
        .unwrap();

        let result = rename(&pro).await;
        assert_conflict_on(&result, &root);

        assert_eq!(read(&root), ROOT);
        assert_eq!(read(&pro), PRO);
        assert!(!dir.path().join("mixer.kicad_pro").exists());
    }

    /// A link to a missing file still occupies the new name.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dangling_link_at_the_new_name_is_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let link = dir.path().join("mixer.kicad_pro");
        std::os::unix::fs::symlink("missing.kicad_pro", &link).unwrap();

        let result = rename(&pro).await;
        assert_conflict_on(&result, &link);

        assert_eq!(read(&pro), PRO);
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    /// The project in `root/folder`, with its backups folder.
    #[cfg(unix)]
    fn project_in_own_directory(root: &Path, folder: &str) -> (PathBuf, PathBuf) {
        let dir = root.join(folder);
        std::fs::create_dir_all(dir.join("multichannel_mixer-backups")).unwrap();
        std::fs::write(
            dir.join("multichannel_mixer-backups/multichannel_mixer.zip"),
            "backup",
        )
        .unwrap();
        (project(&dir), dir)
    }

    /// A rename served with a report store of its own; returns the result and
    /// the number of reports captured.
    #[cfg(unix)]
    async fn served_rename(pro: &Path, rename_directory: bool) -> (CallToolResult, usize) {
        let handler = crate::test_handler(ServerConfig {
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1293, "method": "tools/call",
                "params": { "name": "rename_project", "arguments": {
                    "project": pro.to_string_lossy(), "new_name": "mixer",
                    "rename_directory": rename_directory
                }}
            }))
            .await
            .expect("tools/call receives a response");
        let result = serde_json::from_value(response.result.expect("a result")).unwrap();
        (result, reporter.captured().len())
    }

    /// Every path under `root`, with its contents or link target.
    #[cfg(unix)]
    fn tree(root: &Path) -> Vec<(PathBuf, String)> {
        let mut entries = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(path) = pending.pop() {
            let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
            let contents = if kind.is_symlink() {
                format!("-> {}", std::fs::read_link(&path).unwrap().display())
            } else if kind.is_dir() {
                pending.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                "dir".to_owned()
            } else {
                read(&path)
            };
            entries.push((path, contents));
        }
        entries.sort();
        entries
    }

    /// The backups folder and the directory are checked with the files: a
    /// link to nothing at either new name is refused before anything moves.
    /// The directory is checked only when it is to be renamed.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_occupied_folder_name_is_refused_before_anything_moves() {
        for (folder, rename_dir, dir_renamed) in [
            ("multichannel_mixer", true, true),
            ("multichannel_mixer", false, false),
            ("other", true, false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (pro, dir) = project_in_own_directory(root.path(), folder);
            let backups = dir.join("mixer-backups");
            let new_dir = root.path().join("mixer");
            std::os::unix::fs::symlink("missing", &backups).unwrap();
            std::os::unix::fs::symlink("missing", &new_dir).unwrap();
            let before = tree(root.path());

            let (result, reports) = served_rename(&pro, rename_dir).await;
            assert!(result.is_error, "{:?}", body(&result));
            let body = body(&result);
            assert_eq!(body["error"]["kind"], "conflict", "{body}");
            let mut clashes = vec![backups.display().to_string()];
            if dir_renamed {
                clashes.push(new_dir.display().to_string());
            }
            assert_eq!(body["error"]["paths"], json!(clashes), "{body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .starts_with("Refusing to rename: these targets already exist:"),
                "{body}"
            );
            assert_eq!(reports, 0, "a refusal is not a bug report");
            assert_eq!(tree(root.path()), before);
        }
    }

    /// A folder rename that fails once the files have moved says what moved,
    /// which files were rewritten and which rename was not attempted, and
    /// stays reportable.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_folder_rename_failing_after_the_files_moved_reports_what_moved() {
        for backups_fail in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (pro, dir) = project_in_own_directory(root.path(), "multichannel_mixer");
            let old_backups = dir.join("multichannel_mixer-backups");
            let new_backups = dir.join("mixer-backups");
            let new_dir = root.path().join("mixer");
            // Occupied after the check, while the files are renamed.
            let (from, to) = if backups_fail {
                (old_backups.clone(), new_backups.clone())
            } else {
                (dir.clone(), new_dir.clone())
            };
            rename_rewrite_hook::set({
                let to = to.clone();
                move |_| std::fs::write(to, "").unwrap()
            });
            let (result, reports) = served_rename(&pro, true).await;
            assert!(!rename_rewrite_hook::armed(), "the hook did not run");

            assert!(result.is_error, "{:?}", body(&result));
            let error = &body(&result)["error"];
            assert_eq!(error["kind"], "mutation_outcome_uncertain", "{error}");
            assert_eq!(error["path"], dir.display().to_string(), "{error}");
            let reason = error["reason"].as_str().unwrap();
            let root_sheet = dir.join("multichannel_mixer.kicad_sch");
            let files = [
                (pro.clone(), dir.join("mixer.kicad_pro")),
                (root_sheet, dir.join("mixer.kicad_sch")),
            ];
            for (from, to) in &files {
                assert!(to.exists() && !from.exists(), "{}", to.display());
            }
            let (moved, failed) = reason.split_once(", but renaming ").unwrap();
            let folders = (!backups_fail).then(|| (old_backups.clone(), new_backups.clone()));
            for pair in files.iter().chain(&folders) {
                let pair = format!("{} to {}", pair.0.display(), pair.1.display());
                assert!(moved.contains(&pair), "{pair} missing from {reason}");
            }
            // The child sheet keeps its name; its references were rewritten.
            let (_, rewrites) = moved.split_once("rewrote project references in [").unwrap();
            for file in [
                "mixer.kicad_pro",
                "mixer.kicad_sch",
                "multichannel_channel_strip.kicad_sch",
            ] {
                let file = dir.join(file).display().to_string();
                assert!(rewrites.contains(&file), "{file} missing from {reason}");
            }
            let child = read(&dir.join("multichannel_channel_strip.kicad_sch"));
            assert!(child.contains("(project \"mixer\"") && !child.contains("(project \"multi"));
            let pair = format!("{} to {} failed", from.display(), to.display());
            assert!(failed.starts_with(&pair), "{pair} missing from {reason}");
            let skipped = if backups_fail {
                let (dir, new_dir) = (dir.display(), new_dir.display());
                format!(" Renaming {dir} to {new_dir} was not attempted.")
            } else {
                String::new()
            };
            let end = format!(").{skipped} Nothing was undone.");
            assert!(failed.ends_with(&end), "{end:?} missing from {reason}");
            assert_eq!(reports, 1, "an unexpected failure stays reportable");
            let backups = if backups_fail {
                old_backups
            } else {
                new_backups
            };
            assert_eq!(read(&backups.join("multichannel_mixer.zip")), "backup");
            assert!(dir.exists());
        }
    }

    /// A journal an interrupted edit left on the old root name is completed
    /// before anything moves; after the renames it could only fail.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_journal_left_on_the_old_name_is_recovered_before_the_rename() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let root = dir.path().join("multichannel_mixer.kicad_sch");
        // The sealed entry sorts first, so the root is never written and the
        // journal stays pending on it.
        let sealed = dir.path().join("a_sealed");
        std::fs::create_dir(&sealed).unwrap();
        std::fs::write(sealed.join("notes.txt"), "before").unwrap();
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(sealed.join("probe"), "").is_ok() {
            return; // Permissions are not enforced (running as root).
        }
        let edited = format!("{ROOT}\r\n");
        let failure = try_commit_file_transaction(
            dir.path(),
            vec![
                FileTransition::replace(sealed.join("notes.txt"), "before", "after"),
                FileTransition::replace(&root, ROOT, edited.clone()),
            ],
        )
        .expect_err("the sealed entry cannot be written");
        assert!(failure.journal.is_some(), "{:?}", failure.error);
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            read(&root),
            ROOT,
            "the journal is still pending on the root"
        );

        let result = rename(&pro).await;
        assert!(!result.is_error, "{:?}", body(&result));
        let renamed = read(&dir.path().join("mixer.kicad_sch"));
        assert_eq!(
            renamed.replace("(project \"mixer\"", "(project \"multichannel_mixer\""),
            edited,
            "the recovered edit must survive the rename"
        );
    }

    /// A rollback that cannot put a file back is not reported as one.
    #[tokio::test]
    async fn a_rollback_that_fails_is_reported_as_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let child_path = dir.path().join("multichannel_channel_strip.kicad_sch");
        let saved = format!("{CHILD}\r\n");
        let result = rename_with_hook(&pro, {
            let saved = saved.clone();
            move |dir| {
                std::fs::write(&child_path, saved).unwrap();
                // Something now occupies the old root name.
                std::fs::create_dir(dir.join("multichannel_mixer.kicad_sch")).unwrap();
            }
        })
        .await;

        let error = &body(&result)["error"];
        assert_eq!(error["kind"], "mutation_outcome_uncertain", "{error}");
        assert_eq!(error["path"], dir.path().display().to_string(), "{error}");
        assert!(
            error["reason"]
                .as_str()
                .unwrap()
                .contains("mixer.kicad_sch back to"),
            "{error}"
        );
        assert_eq!(read(&dir.path().join("mixer.kicad_sch")), ROOT);
    }
}

/// KiCad's split project with its board (`sheet_split_kicad10/README.md`), and
/// custom rules beside it. KiCad finds the rules by the board's file name, so
/// a rename has to take them along.
#[cfg(test)]
mod rename_board_companion_tests {
    use super::rename_hierarchy_tests::body;
    use super::*;
    use copperpour_tool_api::test_support::test_ctx;

    const PRO: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/sheet_split_kicad10/split/split.kicad_pro"
    );
    const SCH: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/sheet_split_kicad10/split/split.kicad_sch"
    );
    const PCB: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/sheet_split_kicad10/split_populated.kicad_pcb"
    );
    /// A rule named like the project must come through unchanged.
    const RULES: &str = "(version 1)\n(rule \"split\"\n\t(constraint clearance (min 0.3mm)))\n";

    fn project(dir: &Path) -> PathBuf {
        std::fs::write(dir.join("split.kicad_sch"), SCH).unwrap();
        std::fs::write(dir.join("split.kicad_pcb"), PCB).unwrap();
        let pro = dir.join("split.kicad_pro");
        std::fs::write(&pro, PRO).unwrap();
        pro
    }

    async fn rename(args: serde_json::Value) -> CallToolResult {
        handle_rename_project(&args, &test_ctx()).await.unwrap()
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[tokio::test]
    async fn custom_rules_follow_the_board_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        std::fs::write(dir.path().join("split.kicad_dru"), RULES).unwrap();

        for dry_run in [true, false] {
            let result =
                rename(json!({ "project": pro, "new_name": "bench", "dry_run": dry_run })).await;
            assert!(!result.is_error, "{:?}", body(&result));
            let answer = body(&result);
            assert!(
                answer["files"]
                    .as_array()
                    .unwrap()
                    .contains(&json!({ "from": "split.kicad_dru", "to": "bench.kicad_dru" })),
                "{answer}"
            );
            let [there, gone] = if dry_run {
                ["split.kicad_dru", "bench.kicad_dru"]
            } else {
                ["bench.kicad_dru", "split.kicad_dru"]
            };
            assert_eq!(read(&dir.path().join(there)), RULES);
            assert!(!dir.path().join(gone).exists());
        }
    }

    /// With or without rules of its own to move: KiCad would load the file
    /// already at the new name either way.
    #[tokio::test]
    async fn rules_already_at_the_new_name_refuse_the_rename() {
        for own_rules in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let pro = project(dir.path());
            if own_rules {
                std::fs::write(dir.path().join("split.kicad_dru"), RULES).unwrap();
            }
            let occupied = dir.path().join("bench.kicad_dru");
            std::fs::write(&occupied, "(version 1)\n").unwrap();

            let result = rename(json!({ "project": pro, "new_name": "bench" })).await;
            assert!(result.is_error, "own rules: {own_rules}");
            let error = &body(&result)["error"];
            assert_eq!(error["kind"], "conflict");
            assert_eq!(error["paths"], json!([occupied.display().to_string()]));
            assert_eq!(read(&pro), PRO);
            assert_eq!(read(&dir.path().join("split.kicad_pcb")), PCB);
            assert_eq!(read(&occupied), "(version 1)\n");
        }
    }

    /// A board that already has the new name keeps the rules it already uses.
    #[tokio::test]
    async fn a_project_renamed_to_match_its_board_keeps_the_boards_rules() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());
        let board = dir.path().join("bench.kicad_pcb");
        std::fs::rename(dir.path().join("split.kicad_pcb"), &board).unwrap();
        let rules = dir.path().join("bench.kicad_dru");
        std::fs::write(&rules, RULES).unwrap();

        let result = rename(json!({ "project": pro, "new_name": "bench" })).await;
        assert!(!result.is_error, "{:?}", body(&result));
        assert!(dir.path().join("bench.kicad_pro").exists());
        assert_eq!(read(&board), PCB);
        assert_eq!(read(&rules), RULES);
    }

    /// The usual project: a board and no custom rules. The missing file is not
    /// planned, so there is nothing for the rename to fail on.
    #[tokio::test]
    async fn a_board_without_custom_rules_renames_without_a_rules_entry() {
        let dir = tempfile::tempdir().unwrap();
        let pro = project(dir.path());

        for dry_run in [true, false] {
            let result =
                rename(json!({ "project": pro, "new_name": "bench", "dry_run": dry_run })).await;
            assert!(!result.is_error, "{:?}", body(&result));
            assert_eq!(
                body(&result)["files"],
                json!([
                    { "from": "split.kicad_pro", "to": "bench.kicad_pro" },
                    { "from": "split.kicad_sch", "to": "bench.kicad_sch" },
                    { "from": "split.kicad_pcb", "to": "bench.kicad_pcb" },
                ])
            );
        }
        assert!(dir.path().join("bench.kicad_pcb").exists());
        assert!(!dir.path().join("bench.kicad_dru").exists());
    }
}
