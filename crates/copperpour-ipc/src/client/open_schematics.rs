//! The files of the schematics KiCad 11 has open (#1883).

use super::*;
use kiapi::schematic::{commands as sch, types::SheetInstance};
use std::path::Path;
use std::time::{Duration, Instant};

impl KiCadIpcClient {
    /// The file of every sheet of every schematic KiCad has open, asked within
    /// `limit` overall. None when KiCad has no schematic open or, as before
    /// KiCad 11, has no command that lists the sheets.
    pub fn open_schematic_files(&self, limit: Duration) -> Result<Vec<PathBuf>> {
        let deadline = Instant::now() + limit;
        let open: Option<kiapi::common::commands::GetOpenDocumentsResponse> = self.ask_kicad_11(
            &kiapi::common::commands::GetOpenDocuments {
                r#type: kiapi::common::types::DocumentType::DoctypeSchematic as i32,
            },
            "kiapi.common.commands.GetOpenDocuments",
            deadline,
        )?;
        let mut files = Vec::new();
        for document in open.unwrap_or_default().documents {
            let project = document.project.clone().unwrap_or_default();
            let hierarchy: Option<sch::SchematicHierarchyResponse> = self.ask_kicad_11(
                &sch::GetSchematicHierarchy {
                    document: Some(document),
                },
                "kiapi.schematic.commands.GetSchematicHierarchy",
                deadline,
            )?;
            let variables = text_variables(&project);
            for sheet in hierarchy.unwrap_or_default().top_level_sheets {
                add_sheet_files(Path::new(&project.path), &sheet, &variables, &mut files);
            }
        }
        Ok(files)
    }

    /// `None` when this KiCad does not handle `command`.
    fn ask_kicad_11<M: Message + Default>(
        &self,
        command: &impl Message,
        type_name: &str,
        deadline: Instant,
    ) -> Result<Option<M>> {
        let reply = self.send_command_with_deadline(
            command,
            type_name,
            COMMAND_RECV_TIMEOUT,
            Some(deadline),
        );
        match reply {
            Err(error)
                if ApiStatusError::from_error(&error)
                    .is_some_and(ApiStatusError::is_unsupported) =>
            {
                Ok(None)
            }
            reply => unpack_required(reply?, type_name).map(Some),
        }
    }
}

/// What KiCad's loader replaces in a sheet's file name, which the hierarchy
/// gives as written. It leaves `${KIPRJMOD}` and environment variables alone.
fn text_variables(project: &kiapi::common::types::ProjectSpecifier) -> Vec<(String, String)> {
    let file = Path::new(&project.path).join(format!("{}.kicad_pro", project.name));
    let settings: serde_json::Value = std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let variables = settings["text_variables"].as_object().into_iter().flatten();
    variables
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .chain([("PROJECTNAME".to_owned(), project.name.clone())])
        .collect()
}

/// KiCad names a sheet's file relative to the folder of the sheet it is on,
/// and a top-level sheet's relative to the project folder.
fn add_sheet_files(
    folder: &Path,
    sheet: &SheetInstance,
    variables: &[(String, String)],
    files: &mut Vec<PathBuf>,
) {
    let mut name = sheet.filename.clone();
    for (variable, value) in variables {
        name = name.replace(&format!("${{{variable}}}"), value);
    }
    let file = folder.join(name);
    let folder = file.parent().unwrap_or(folder);
    for child in &sheet.children {
        add_sheet_files(folder, child, variables, files);
    }
    files.push(file);
}
