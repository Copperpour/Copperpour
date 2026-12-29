//! `downgrade_design`: a copy of a design or library that an older KiCad opens,
//! made by KiCad 11's `kicad-cli` (#1893). The source is only read.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::cli::{self, api_server, downgrade};
use crate::tools::cli_refusal::{CliInput, output_io_reason, output_refusal};
use crate::tools::library::restore_downgraded_library_paths;
use crate::tools::{
    ContextFlavor, ToolContext, ToolDef, get_path, invalid_arg, opt_bool, opt_bool_flag,
};
use serde_json::json;
use std::io::ErrorKind;
use std::path::Path;

const OPERATION: &str = "downgrade_design";

/// kicad-cli's `ERR_UNKNOWN`: it could not read or convert the design.
const EXIT_NOT_CONVERTED: i32 = 2;

pub(super) fn tool<F: ContextFlavor>() -> ToolDef<F> {
    crate::tool!(
        "downgrade_design",
        "Write a copy of a saved design or library that an older KiCad can open, with KiCad \
         11's kicad-cli. The source is never changed, and the copy is always a new file or \
         folder. A project (.kicad_pro) is copied to a folder with its board, sheets, \
         libraries, library tables and design rules, but without 3D models, datasheets and \
         other files; a root schematic (.kicad_sch) to a folder with its sheets, without \
         libraries; a board (.kicad_pcb), a symbol library (.kicad_sym) and a footprint \
         library (.pretty) each to one of the same kind. changes lists every feature that the \
         older format lacks and that KiCad approximates or drops. A dry run (the default) \
         makes the whole conversion, reports it and keeps no copy, so it takes as long as the \
         real one. Otherwise a design with changes is refused as plan_blocked unless \
         allow_data_loss is true, and so is one that KiCad cannot convert. Unsaved edits in \
         an open editor are not included. Requires KiCad 11 or later; returns \
         unsupported_capability on KiCad 10.",
        json!({
            "type": "object",
            "properties": {
                "source": { "type": "string", "description": "Path to a .kicad_pro, .kicad_pcb, root .kicad_sch or .kicad_sym file, or to a .pretty directory" },
                "output": { "type": "string", "description": "Path of the copy, where nothing may be yet, in a folder that exists: a folder for a .kicad_pro or .kicad_sch source, otherwise a path with the source's extension. The copy of a project or footprint library must be outside its folder" },
                "target": { "type": "string", "enum": ["10.0", "9.0"], "default": "10.0", "description": "KiCad version that has to open the copy" },
                "dry_run": { "type": "boolean", "default": true, "description": "Report the changes and keep no copy. false writes the copy" },
                "allow_data_loss": { "type": "boolean", "default": false, "description": "Write the copy even though KiCad approximates or drops the features in changes (kicad-cli's --force)" }
            },
            "required": ["source", "output"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_downgrade_design(args, ctx).await }
    )
}

fn blocked(reasons: Vec<String>, message: String) -> CallToolResult {
    let operation = OPERATION.into();
    CallToolResult::error_kind(ToolErrorKind::PlanBlocked { operation, reasons }, message)
}

fn blocked_by(message: String) -> CallToolResult {
    blocked(vec![message.clone()], message)
}

/// The refusal for an `output` where something is already.
fn occupied(output: &Path) -> CallToolResult {
    let path = output.display().to_string();
    let message = format!(
        "'{path}' already exists, so no copy was written. Choose a path where nothing is yet."
    );
    let paths = vec![path];
    CallToolResult::error_kind(ToolErrorKind::Conflict { paths }, message)
}

/// The version refusal, or the one for a missing kicad-cli.
async fn kicad_refusal(kicad_cli: &str) -> anyhow::Result<Option<CallToolResult>> {
    match api_server::version_before_kicad_11(kicad_cli).await {
        Ok(None) => Ok(None),
        Ok(Some(version)) => Ok(Some(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: OPERATION.into(),
                kicad_version: Some(version.clone()),
            },
            format!(
                "{OPERATION} needs KiCad 11 or later, and '{kicad_cli}' is {version}. No copy was \
                 written. Set kicad_cli in the Copperpour configuration to a KiCad 11 kicad-cli."
            ),
        ))),
        Err(error)
            if error
                .downcast_ref::<cli::CliSpawnError>()
                .is_some_and(|spawn| spawn.source.kind() == ErrorKind::NotFound) =>
        {
            Ok(Some(blocked_by(format!(
                "kicad-cli was not found (configured as '{kicad_cli}'). Install KiCad 11, or set \
                 kicad_cli in the Copperpour configuration to its kicad-cli, then retry."
            ))))
        }
        Err(error) => Err(error),
    }
}

async fn handle_downgrade_design(
    args: &serde_json::Value,
    ctx: &ToolContext<impl ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let source = get_path(args, "source")?;
    let output = get_path(args, "output")?;
    let target = args["target"].as_str().unwrap_or("10.0");
    let (dry_run, allow_data_loss) = match (
        opt_bool_flag(args, "dry_run"),
        opt_bool(args, "allow_data_loss"),
    ) {
        (Ok(dry_run), Ok(allow)) => (dry_run.unwrap_or(true), allow),
        (Err(refusal), _) | (_, Err(refusal)) => return Ok(refusal),
    };

    let extension = |path: &Path| {
        let extension = path.extension().unwrap_or_default();
        extension.to_string_lossy().to_ascii_lowercase()
    };
    let source_extension = extension(&source);
    let kind = match source_extension.as_str() {
        "kicad_pro" => "project",
        "kicad_pcb" => "pcb",
        "kicad_sch" => "sch",
        "kicad_sym" => "sym",
        "pretty" => "fp",
        _ => {
            return Ok(invalid_arg(
                "source",
                "must be a .kicad_pro, .kicad_pcb, .kicad_sch or .kicad_sym file, or a .pretty \
                 directory",
            ));
        }
    };
    if kind == "fp" {
        match std::fs::metadata(&source) {
            Ok(found) if found.is_dir() => {}
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::file_not_found(&source),
                    format!("Footprint library not found: '{}'", source.display()),
                ));
            }
            Ok(_) => {
                return Ok(invalid_arg(
                    "source",
                    format!("'{}' must name a directory", source.display()),
                ));
            }
            Err(error) => {
                return Ok(invalid_arg(
                    "source",
                    format!("cannot open '{}': {error}", source.display()),
                ));
            }
        }
    } else {
        let input = CliInput {
            path: &source,
            field: "source",
            operation: OPERATION,
        };
        if let Some(refusal) = input.open_refusal()? {
            return Ok(refusal);
        }
    }
    let source = std::path::absolute(source)?;

    let Some(name) = output.file_name() else {
        return Ok(invalid_arg("output", "must name a new file or folder"));
    };
    let absolute = std::path::absolute(&output)?;
    let parent = absolute.parent().unwrap_or(&absolute);
    // Without a trailing separator, which the checks would not see through.
    let output = parent.join(name);
    let real_parent = match std::fs::canonicalize(parent) {
        Ok(real_parent) => real_parent,
        Err(error) => {
            return Ok(invalid_arg(
                "output",
                format!(
                    "the folder '{}' cannot be used: {error}. Create it, or choose another.",
                    parent.display()
                ),
            ));
        }
    };
    match output.symlink_metadata() {
        Ok(_) => return Ok(occupied(&output)),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Ok(invalid_arg(
                "output",
                format!("'{}' cannot be used: {error}", output.display()),
            ));
        }
    }
    if matches!(kind, "pcb" | "sym" | "fp") && extension(&output) != source_extension {
        return Ok(invalid_arg(
            "output",
            format!("must end in .{source_extension}, as the source does"),
        ));
    }
    // KiCad copies what is in this folder, and the source stays as it is.
    let folder = match kind {
        "project" => source.parent(),
        "fp" => Some(source.as_path()),
        _ => None,
    };
    if let Some(folder) = folder
        && real_parent.starts_with(std::fs::canonicalize(folder)?)
    {
        return Ok(invalid_arg(
            "output",
            format!("must be outside '{}'", folder.display()),
        ));
    }

    let kicad_cli = &ctx.config.kicad_cli;
    if let Some(refusal) = kicad_refusal(kicad_cli).await? {
        return Ok(refusal);
    }
    let converted =
        downgrade::downgrade_into_staging(kicad_cli, kind, &source, &output, target, dry_run).await;
    let copy = match converted {
        Ok(copy) => copy,
        Err(error) => {
            if let Some(refusal) = output_refusal(&error, &source_extension) {
                return Ok(refusal);
            }
            return match error.downcast_ref::<cli::CliExitError>() {
                Some(exit)
                    if matches!(
                        exit.code,
                        Some(EXIT_NOT_CONVERTED | cli::EXIT_INVALID_INPUT_FILE)
                    ) =>
                {
                    Ok(blocked_by(format!(
                        "KiCad cannot convert '{}' for KiCad {target}, so no copy was written. {exit}",
                        source.display()
                    )))
                }
                _ => Err(error),
            };
        }
    };

    // Only the copy of a project has library tables.
    if kind == "project"
        && let Some(project) = source.parent()
    {
        restore_downgraded_library_paths(project, &copy.path)?;
    }

    let data_loss = !copy.changes.is_empty();
    let changes = json!(copy.changes);
    if !dry_run {
        if data_loss && !allow_data_loss {
            let reasons: Vec<String> = copy
                .changes
                .iter()
                .map(|c| format!("{}: {} ({}): {}", c.action, c.feature, c.count, c.detail))
                .collect();
            let message = format!(
                "KiCad {target} lacks features of '{}', so no copy was written. Pass \
                 allow_data_loss: true to write it without them. {}",
                source.display(),
                reasons.join("; ")
            );
            return Ok(blocked(reasons, message));
        }
        if let Err(error) = copy.publish(&output) {
            if error.kind() == ErrorKind::AlreadyExists {
                return Ok(occupied(&output));
            }
            return match output_io_reason(&output, &error) {
                Some(reason) => Ok(invalid_arg("output", reason)),
                None => Err(error.into()),
            };
        }
    }
    Ok(CallToolResult::json(&json!({
        "dry_run": dry_run,
        "source": source.display().to_string(),
        "output": output.display().to_string(),
        "target": target,
        "written": !dry_run,
        "data_loss": data_loss,
        "changes": changes,
    })))
}

#[cfg(all(test, unix))]
#[path = "downgrade_tests.rs"]
mod tests;
