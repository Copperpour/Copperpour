//! `import_design`: a design of another EDA program as a new KiCad project,
//! with KiCad's own importers (#1895).
//!
//! KiCad 11 converts each file twice: `pcb import` and `sch import` are the
//! only commands with a report, and `import` is the only one that writes a
//! project. The first conversion is thrown away.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::cli::import::{ImportKind, import_project, import_with_report};
use crate::tools::cli::{CliExitError, CliSpawnError, EXIT_INVALID_INPUT_FILE, api_server};
use crate::tools::cli_refusal::CliInput;
use crate::tools::{ToolContext, get_path, invalid_arg, opt_string};
use anyhow::Context;
use copperpour_sexp::paths::display_path;
use serde_json::{Map, Value, json};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const TOOL: &str = "import_design";

/// KiCad 10's exit code for a file that no importer knows or that does not
/// load. KiCad 11 has [`EXIT_INVALID_INPUT_FILE`] for both, and uses this one
/// for failures of its own.
const KICAD_10_EXIT_NOT_IMPORTED: i32 = 2;

fn field(kind: ImportKind) -> &'static str {
    match kind {
        ImportKind::Board => "board_file",
        ImportKind::Schematic => "schematic_file",
    }
}

fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn real_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

fn plan_blocked(reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: TOOL.into(),
            reasons: vec![reason.clone()],
        },
        reason,
    )
}

pub(super) async fn handle_import_design(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let output_dir = get_path(args, "output_dir")?;
    let mut sources: Vec<(ImportKind, PathBuf)> = Vec::new();
    for kind in [ImportKind::Board, ImportKind::Schematic] {
        match opt_string(args, field(kind)) {
            Ok(Some(path)) => sources.push((kind, path.into())),
            Ok(None) => {}
            Err(refusal) => return Ok(refusal),
        }
    }
    if sources.is_empty() {
        return Ok(invalid_arg(
            "board_file",
            "pass board_file, schematic_file or both",
        ));
    }
    let Some(name) = output_dir
        .file_name()
        .filter(|_| !output_dir.as_os_str().as_encoded_bytes().contains(&0))
        .map(|name| name.to_string_lossy())
    else {
        return Ok(invalid_arg(
            "output_dir",
            "must name a new folder and must not contain NUL",
        ));
    };
    if output_dir.symlink_metadata().is_ok() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![display_path(&output_dir)],
            },
            format!(
                "'{}' already exists, and an import only writes to a new folder. Nothing was \
                 written. Choose another output_dir.",
                output_dir.display()
            ),
        ));
    }
    for (kind, path) in &sources {
        let input = CliInput {
            path,
            field: field(*kind),
            operation: TOOL,
        };
        if let Some(refusal) = input.open_refusal()? {
            return Ok(refusal);
        }
    }

    let kicad_cli = &ctx.config.kicad_cli;
    let old_version = match api_server::version_before_kicad_11(kicad_cli).await {
        Ok(version) => version,
        Err(error)
            if error
                .downcast_ref::<CliSpawnError>()
                .is_some_and(|spawn| spawn.source.kind() == ErrorKind::NotFound) =>
        {
            return Ok(plan_blocked(format!(
                "kicad-cli was not found (configured as '{kicad_cli}'). Nothing was written. \
                 Install KiCad, or set kicad_cli in the Copperpour configuration to its \
                 kicad-cli, then retry."
            )));
        }
        Err(error) => return Err(error),
    };
    if let Some(version) = &old_version
        && sources
            .iter()
            .any(|(kind, _)| *kind == ImportKind::Schematic)
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: "import_design with schematic_file".into(),
                kicad_version: Some(version.clone()),
            },
            format!(
                "Importing a schematic needs KiCad 11 or later, and '{kicad_cli}' is {version}. \
                 Nothing was written. Set kicad_cli in the Copperpour configuration to a KiCad \
                 11 kicad-cli, or import the board alone with board_file."
            ),
        ));
    }

    let parent = folder_of(&output_dir);
    let staging = match tempfile::Builder::new()
        .prefix(".copperpour-import-")
        .tempdir_in(parent)
    {
        Ok(staging) => staging,
        Err(error) => {
            return Ok(invalid_arg(
                "output_dir",
                format!(
                    "cannot write in its parent folder '{}': {error}. Choose a new folder in an \
                     existing, writable one",
                    parent.display()
                ),
            ));
        }
    };
    // Inside the source's folder, KiCad repeats part of the path for every sheet
    // but the first, so that import runs in the system's temporary folder.
    let in_source_folder = |folder: &Path| {
        let folder = real_path(folder);
        sources
            .iter()
            .any(|(_, source)| folder.starts_with(real_path(folder_of(source))))
    };
    let elsewhere = if in_source_folder(staging.path()) {
        Some(tempfile::tempdir()?)
    } else {
        None
    };
    let work = elsewhere.as_ref().unwrap_or(&staging).path();
    // Not the temporary folder itself, which only its owner can read.
    let design = work.join("design");
    let trial = work.join("trial");
    std::fs::create_dir(&design)?;
    std::fs::create_dir(&trial)?;

    let mut reports = Map::new();
    let kinds: &[ImportKind] = match old_version {
        Some(_) => &[ImportKind::Board],
        None => &[ImportKind::Board, ImportKind::Schematic],
    };
    for &kind in kinds {
        let named = sources.iter().find(|(source, _)| *source == kind);
        // Some programs keep the board and the schematic in one file, and
        // KiCad then imports both.
        let (_, input) = named.unwrap_or(&sources[0]);
        let folder = if old_version.is_some() {
            &design
        } else {
            &trial
        };
        let output = folder.join(format!("{name}.{}", kind.extension()));
        let report = work.join("report.json");
        match import_with_report(kicad_cli, kind, input, &output, &report).await {
            Ok(report) => {
                let key = field(kind).trim_end_matches("_file");
                reports.insert(key.into(), report);
            }
            Err(error) => {
                let not_imported = error.downcast_ref::<CliExitError>().is_some_and(|exit| {
                    exit.code == Some(EXIT_INVALID_INPUT_FILE)
                        || old_version.is_some() && exit.code == Some(KICAD_10_EXIT_NOT_IMPORTED)
                });
                if !not_imported {
                    if kind == ImportKind::Schematic
                        && error.is::<CliExitError>()
                        && in_source_folder(work)
                    {
                        return Ok(invalid_arg(
                            "output_dir",
                            format!(
                                "KiCad cannot write a schematic with several sheets inside the \
                                 source file's folder ({error}). Nothing was written. Choose an \
                                 output_dir outside '{}'",
                                folder_of(input).display()
                            ),
                        ));
                    }
                    return Err(error);
                }
                if named.is_some() {
                    return Ok(not_imported_refusal(kind, input, &error));
                }
            }
        }
    }
    if old_version.is_none() {
        let mut inputs: Vec<&Path> = sources.iter().map(|(_, path)| path.as_path()).collect();
        // KiCad fails when it gets one file twice, whatever the spelling.
        inputs.dedup_by_key(|path| real_path(path));
        let project = design.join(format!("{name}.kicad_pro"));
        import_project(kicad_cli, &inputs, &project).await?;
    }

    // KiCad 11 leaves these items out instead.
    let on_undefined_layer = if old_version.is_some() {
        std::fs::read_to_string(design.join(format!("{name}.kicad_pcb")))?
            .matches("(layer \"UNDEFINED\")")
            .count()
    } else {
        0
    };
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&design)? {
        files.push(entry?.file_name().to_string_lossy().into_owned());
    }
    files.sort();
    let finished = staging.path().join("design");
    if elsewhere.is_some() {
        copy_folder(&design, &finished).context("copy the finished import")?;
    }
    std::fs::rename(&finished, &output_dir)
        .with_context(|| format!("move the finished import to '{}'", output_dir.display()))?;

    let path = |file: &String| output_dir.join(file).display().to_string();
    let named = |extension: &str| {
        let file = format!("{name}.{extension}");
        files.contains(&file).then(|| path(&file))
    };
    let boards: Vec<_> = files
        .iter()
        .filter(|file| file.ends_with(".kicad_pcb"))
        .map(path)
        .collect();
    let mut notes = vec![
        "An imported design needs review before use. Run run_erc on the schematic and run_drc on \
         the board, and compare both with the original."
            .to_string(),
    ];
    if old_version.is_some() {
        notes.push(
            "KiCad 10 reports no skipped items, and layer_mapping lists the layers of the new \
             board, not those of the source. KiCad 11 reports both."
                .into(),
        );
    }
    if on_undefined_layer > 0 {
        notes.push(format!(
            "The board has {on_undefined_layer} item(s) on the layer UNDEFINED, because their \
             source layers have no KiCad layer. run_drc and other kicad-cli commands refuse \
             the board until it is opened in KiCad's PCB Editor to resolve them, and saved. \
             KiCad 11 leaves such items out instead."
        ));
    }
    if boards.len() > 1 {
        notes.push("The source holds several boards, and the board report covers only one.".into());
    }
    Ok(CallToolResult::json(&json!({
        "output_dir": output_dir.display().to_string(),
        "project": named("kicad_pro"),
        "schematic": named("kicad_sch"),
        "boards": boards,
        "files": files,
        "reports": reports,
        "notes": notes,
    })))
}

fn not_imported_refusal(kind: ImportKind, input: &Path, error: &anyhow::Error) -> CallToolResult {
    let path = display_path(input);
    let field = field(kind);
    let reason = error.to_string();
    let message = format!(
        "KiCad could not import {field} '{path}' ({reason}). Nothing was written. Check that \
         {field} names the right file, in a format that this KiCad version imports."
    );
    CallToolResult::error_kind(ToolErrorKind::MalformedFile { path, reason }, message)
}

#[cfg(all(test, unix))]
mod tests;
