//! Exporting a schematic that is a sheet of a larger project.
//!
//! From KiCad 11, kicad-cli refuses such a file (`EESCHEMA_HELPERS::LoadSchematic`)
//! and takes only its root. A plot of the sheet is then made from the root with
//! `--pages`. KiCad 10 plots the file itself, and its `sch export svg` ignores
//! `--pages`, so the root is used only after kicad-cli has refused the sheet.

use super::cli::{CliExitError, EXIT_INVALID_INPUT_FILE};
use super::saved_hierarchy::{SavedHierarchyError, load_saved_hierarchy};
use super::{SchematicTargetError, invalid_arg, resolve_schematic_ownership};
use crate::mcp::protocol::CallToolResult;
use std::path::{Path, PathBuf};

/// The placement of a sheet file that is plotted from its project's root.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RootPlot {
    pub root: PathBuf,
    /// The sheet's page in the project: its first placement in page order.
    pub page: String,
    /// The pages of its other placements, which are not plotted.
    pub other_pages: Vec<String>,
    /// `page` and the pages of the sheets below that placement.
    #[serde(skip)]
    pub subtree_pages: Vec<String>,
}

/// Why kicad-cli's refusal of a sheet could not be answered from its root.
#[derive(Debug, thiserror::Error)]
pub enum SubsheetError {
    #[error("{0}")]
    NeedsRoot(String),
    #[error(transparent)]
    Ownership(SchematicTargetError),
}

impl SubsheetError {
    /// The refusal for the tool argument `field`, which named the sheet.
    pub fn to_tool_result(&self, field: &str) -> CallToolResult {
        match self {
            Self::NeedsRoot(reason) => invalid_arg(field, reason),
            Self::Ownership(error) => error.clone().into_tool_result(),
        }
    }
}

/// Whether kicad-cli refused `schematic` for being a sheet of another one.
///
/// The words are translated, so they are not matched. That refusal names the
/// file, and a file KiCad cannot load gets only "Failed to load schematic". The
/// two must stay apart: from the root, KiCad plots a sheet it cannot load as a
/// blank page and exits 0. A root carries `(sheet_instances …)`, a sheet none.
pub fn is_refusal(code: Option<i32>, diagnostics: &str, schematic: &Path) -> bool {
    code == Some(EXIT_INVALID_INPUT_FILE)
        && schematic
            .file_name()
            .is_some_and(|name| diagnostics.contains(&*name.to_string_lossy()))
        && std::fs::read_to_string(schematic)
            .ok()
            .and_then(|content| copperpour_sexp::parse_sexp(&content).ok())
            .is_some_and(|tree| tree.find("sheet_instances").is_none())
}

fn refused(error: &anyhow::Error, schematic: &Path) -> bool {
    // Only kicad-cli's own failure, not one a caller wrapped in another.
    let error: &(dyn std::error::Error + Send + Sync + 'static) = error.as_ref();
    error
        .downcast_ref::<CliExitError>()
        .is_some_and(|exit| is_refusal(exit.code, &exit.to_string(), schematic))
}

/// The placement to plot instead when `error` is kicad-cli refusing
/// `schematic` as a sheet; any other `error` is returned.
pub fn root_plot_after(error: anyhow::Error, schematic: &Path) -> anyhow::Result<RootPlot> {
    if !refused(&error, schematic) {
        return Err(error);
    }
    let root = single_root(schematic, "plots")?;
    placement_under(&root, schematic).map_err(|reason| {
        SubsheetError::NeedsRoot(format!(
            "'{}' is a sheet of the project rooted at '{root}', and this kicad-cli plots it from \
             there by page number, but {reason}. Nothing was exported. Pass '{root}' to export \
             every sheet.",
            schematic.display(),
            root = root.display()
        ))
        .into()
    })
}

/// `error`, or when it is kicad-cli refusing `schematic` as a sheet, the
/// refusal naming the root. For an `artifact` kicad-cli makes of a whole
/// project only, which must not be passed off as the sheet's.
pub fn whole_project_only(error: anyhow::Error, schematic: &Path, artifact: &str) -> anyhow::Error {
    if !refused(&error, schematic) {
        return error;
    }
    match single_root(schematic, &format!("exports {artifact} of")) {
        Ok(root) => SubsheetError::NeedsRoot(format!(
            "'{}' is a sheet of the project rooted at '{root}'. This kicad-cli exports \
             {artifact} of a root schematic only, and that covers every sheet of the project, \
             not this one alone. Nothing was exported. Pass '{root}' for the whole project.",
            schematic.display(),
            root = root.display(),
        ))
        .into(),
        Err(error) => error.into(),
    }
}

/// The refusal of the tool argument `field` for a [`SubsheetError`]; any other
/// `error` stays one.
pub fn subsheet_refusal(error: anyhow::Error, field: &str) -> anyhow::Result<CallToolResult> {
    match error.downcast_ref::<SubsheetError>() {
        Some(refusal) => Ok(refusal.to_tool_result(field)),
        None => Err(error),
    }
}

/// The root of the one project that places `schematic`.
fn single_root(schematic: &Path, does: &str) -> Result<PathBuf, SubsheetError> {
    let owner = resolve_schematic_ownership(schematic)
        .map_err(SubsheetError::Ownership)?
        .filter(|owner| !super::same_schematic_document(&owner.root_schematic, schematic));
    let Some(owner) = owner else {
        return Err(SubsheetError::NeedsRoot(format!(
            "'{}' is a sheet of another schematic, and this kicad-cli {does} root schematics \
             only. No project beside or above it places it. Nothing was exported. Pass the root \
             schematic of its project.",
            schematic.display()
        )));
    };
    if owner.top_level_sheets.len() != 1 {
        return Err(SubsheetError::NeedsRoot(format!(
            "'{}' is a sheet under '{}', one of several top-level sheets of '{}', and this \
             kicad-cli {does} root schematics only. Nothing was exported. Pass '{}' instead.",
            schematic.display(),
            owner.root_schematic.display(),
            owner.project_file.display(),
            owner.root_schematic.display()
        )));
    }
    Ok(owner.root_schematic)
}

/// Where the hierarchy saved under `root` places `schematic`, or why its page
/// there is not known.
pub fn placement_under(root: &Path, schematic: &Path) -> Result<RootPlot, String> {
    let hierarchy = load_saved_hierarchy(root).map_err(|error| match error {
        SavedHierarchyError::Missing { path } => {
            format!("its sheet '{}' does not exist", path.display())
        }
        SavedHierarchyError::Invalid { path, reason } => {
            format!("'{}' cannot be read: {reason}", path.display())
        }
    })?;
    let mut placements = hierarchy.instances.iter().filter(|instance| {
        super::same_schematic_document(&hierarchy.files[instance.file].path, schematic)
    });
    let placed = placements.next().ok_or("no sheet there uses it")?;
    let below = format!("{}/", placed.path);
    let mut subtree_pages = vec![placed.page.clone()];
    subtree_pages.extend(
        hierarchy
            .instances
            .iter()
            .filter(|instance| instance.path.starts_with(&below))
            .map(|instance| instance.page.clone()),
    );
    // KiCad gives an empty or repeated page a new number when it loads the
    // project; which sheet keeps a repeated one is not certain from the file.
    if let Some(page) = subtree_pages.iter().find(|page| {
        hierarchy
            .instances
            .iter()
            .filter(|instance| instance.page_in_file.as_ref() == Some(*page))
            .count()
            != 1
    }) {
        return Err(format!(
            "page {page} is not recorded for exactly one sheet; open the project in KiCad and \
             save it to renumber its pages"
        ));
    }
    Ok(RootPlot {
        root: root.to_path_buf(),
        page: placed.page.clone(),
        other_pages: placements.map(|instance| instance.page.clone()).collect(),
        subtree_pages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::nested_pages_project;

    #[test]
    fn only_exit_3_naming_a_sheet_that_is_no_root_is_a_refusal() {
        let directory = tempfile::tempdir().unwrap();
        let project = nested_pages_project(directory.path());
        let bank = project.join("bank.kicad_sch");
        let root = project.join("nested_pages.kicad_sch");

        assert!(is_refusal(Some(3), "'bank.kicad_sch' refused", &bank));
        assert!(!is_refusal(Some(2), "'bank.kicad_sch' refused", &bank));
        assert!(!is_refusal(Some(3), "Failed to load schematic", &bank));
        assert!(!is_refusal(
            Some(3),
            "'nested_pages.kicad_sch' refused",
            &root
        ));
    }

    #[test]
    fn a_sheet_placed_twice_is_plotted_at_its_first_page_with_the_sheets_below() {
        let directory = tempfile::tempdir().unwrap();
        let project = nested_pages_project(directory.path());
        let root = project.join("nested_pages.kicad_sch");

        assert_eq!(
            placement_under(&root, &project.join("bank.kicad_sch")).unwrap(),
            RootPlot {
                root,
                page: "2".into(),
                other_pages: vec!["10".into()],
                subtree_pages: vec!["2".into(), "3".into(), "4".into()],
            }
        );
    }

    /// KiCad renumbers a repeated page when it loads the project, so `--pages`
    /// could plot the other sheet.
    #[test]
    fn a_repeated_page_is_not_plotted() {
        let directory = tempfile::tempdir().unwrap();
        let project = nested_pages_project(directory.path());
        let root = project.join("nested_pages.kicad_sch");
        let saved = std::fs::read_to_string(&root).unwrap();
        assert_eq!(saved.matches("(page \"10\")").count(), 1);
        std::fs::write(&root, saved.replace("(page \"10\")", "(page \"2\")")).unwrap();

        let reason = placement_under(&root, &project.join("bank.kicad_sch")).unwrap_err();
        assert!(reason.contains("page 2 is not recorded"), "{reason}");
    }
}
