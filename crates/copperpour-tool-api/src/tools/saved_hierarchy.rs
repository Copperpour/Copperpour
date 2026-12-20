//! Reading a saved schematic hierarchy off disk in eeschema's own walk order:
//! per-file page records, instance paths and page-number ordering.

use super::MAX_HIERARCHY_DEPTH;
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use copperpour_sexp::{DocumentReadError, SexpNode, parse_sexp, read_consistent_with_stage};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The oldest root format whose sheet blocks carry their own page records
/// (`(sheet (instances …))`); before it eeschema read pages from the root's
/// `(sheet_instances …)` alone.
const SHEET_INSTANCES_IN_SHEETS: u64 = 20221110;

/// One schematic file of a saved hierarchy, read once however often it is
/// instanced.
pub struct SavedSheetFile {
    /// The path as the walk reached it: the root as given, then each parent's
    /// directory joined with its `Sheetfile`.
    pub path: PathBuf,
    pub canonical: PathBuf,
    pub content: String,
    pub tree: SexpNode,
}

/// One sheet instance: the `(path …)` a placed symbol of its file records.
pub struct SavedSheetInstance {
    pub path: String,
    /// Index into [`SavedHierarchy::files`].
    pub file: usize,
    /// The page the parent's sheet block records for this instance, as
    /// eeschema's parser reads it; `None` when it records none.
    pub page_in_file: Option<String>,
    /// The page eeschema uses once it has repaired empty and repeated pages.
    pub page: String,
    /// eeschema's sheet number, the second annotation sort key: the page as an
    /// integer, else the virtual page.
    pub sheet_number: i64,
}

/// Every sheet instance under a root, in eeschema's `Hierarchy()` order.
pub struct SavedHierarchy {
    pub root_uuid: String,
    /// `files[0]` is the root.
    pub files: Vec<SavedSheetFile>,
    pub instances: Vec<SavedSheetInstance>,
}

#[derive(Debug)]
pub enum SavedHierarchyError {
    /// A sheet file the hierarchy names does not exist.
    Missing { path: PathBuf },
    /// A file that cannot be read, parsed or walked as a hierarchy.
    Invalid { path: PathBuf, reason: String },
}

impl SavedHierarchyError {
    pub fn into_tool_result(self) -> CallToolResult {
        match self {
            Self::Missing { path } => CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Sheet file not found: {}", path.display()),
            ),
            Self::Invalid { path, reason } => {
                let reason = format!("{}: {reason}", path.display());
                CallToolResult::error_kind(
                    ToolErrorKind::HandlerError {
                        reason: reason.clone(),
                    },
                    format!("Cannot walk the schematic hierarchy: {reason}"),
                )
            }
        }
    }
}

/// Walk the saved hierarchy under `root` the way eeschema 10 builds it: one
/// instance per sheet placement, children in sheet-position order, pages
/// repaired and sorted as it does on load. Fails closed: a missing, unreadable
/// or unparsable file, a sheet block without a uuid, `Sheetfile` or position,
/// a repeated sheet uuid, a cycle, or more than [`MAX_HIERARCHY_DEPTH`] levels
/// is an error, never a skipped subtree.
pub fn load_saved_hierarchy(root: &Path) -> Result<SavedHierarchy, SavedHierarchyError> {
    load_saved_hierarchy_with_stage(root).map_err(|error| match error {
        StagedHierarchyError::Structure(error) => error,
        StagedHierarchyError::Resolve { path, error } => SavedHierarchyError::Invalid {
            path,
            reason: error.to_string(),
        },
        StagedHierarchyError::Read { path, error } => SavedHierarchyError::Invalid {
            path,
            reason: error.to_string(),
        },
    })
}

/// Keep lock and document I/O errors distinct from hierarchy errors for callers
/// that classify them at the tool boundary.
#[derive(Debug)]
pub enum StagedHierarchyError {
    Structure(SavedHierarchyError),
    Resolve {
        path: PathBuf,
        error: std::io::Error,
    },
    Read {
        path: PathBuf,
        error: Box<DocumentReadError>,
    },
}

fn invalid_sheet(path: &Path, reason: String) -> StagedHierarchyError {
    StagedHierarchyError::Structure(SavedHierarchyError::Invalid {
        path: path.to_path_buf(),
        reason,
    })
}

/// [`load_saved_hierarchy`] with the original failing read stage and path.
pub fn load_saved_hierarchy_with_stage(
    root: &Path,
) -> Result<SavedHierarchy, StagedHierarchyError> {
    let mut files = Vec::new();
    let mut by_canonical = HashMap::new();
    let root_file = load_saved_sheet_file(root, &mut files, &mut by_canonical)?;
    let invalid = |reason| invalid_sheet(root, reason);
    let tree = &files[root_file].tree;
    let version = tree.find_f64("version").map(|v| v as u64);
    if version.is_none_or(|v| v < SHEET_INSTANCES_IN_SHEETS) {
        return Err(invalid(format!(
            "its format ({}) predates per-sheet instance records ({SHEET_INSTANCES_IN_SHEETS}); \
             open and save it in KiCad 7 or later first",
            version.map_or_else(|| "no version".to_string(), |v| v.to_string())
        )));
    }
    let root_uuid = tree
        .find_str("uuid")
        .ok_or_else(|| invalid("the root has no (uuid …)".to_string()))?
        .to_string();
    let root_page = tree
        .find("sheet_instances")
        .and_then(|instances| {
            instances
                .find_all("path")
                .into_iter()
                .find(|path| path.get(1).and_then(SexpNode::as_str) == Some("/"))
        })
        .and_then(|path| path.find_str("page"))
        .map(read_page_number);

    let mut visits = Vec::new();
    walk_saved_sheet(
        root_file,
        format!("/{root_uuid}"),
        root_page,
        &mut vec![root_file],
        &mut files,
        &mut by_canonical,
        &mut visits,
    )?;

    Ok(SavedHierarchy {
        root_uuid,
        files,
        instances: saved_sheet_instances(visits),
    })
}

/// The instances of `visits` (walk order) with their pages repaired and in
/// page order, as eeschema does on load. In page order, the first instance to
/// carry a page keeps it; an empty or repeated one is given the lowest positive
/// integer no instance records and none has been given.
pub fn saved_sheet_instances(
    visits: Vec<(String, usize, Option<String>)>,
) -> Vec<SavedSheetInstance> {
    let recorded: Vec<&str> = visits
        .iter()
        .map(|(_, _, page)| page.as_deref().unwrap_or(""))
        .collect();
    let mut page_order: Vec<usize> = (0..visits.len()).collect();
    page_order.sort_by(|&a, &b| compare_page_numbers(recorded[a], recorded[b]));

    let reserved: HashSet<&str> = recorded
        .iter()
        .copied()
        .filter(|page| !page.is_empty())
        .collect();
    let mut kept = HashSet::new();
    let mut last_given = 0u64;
    let mut pages = vec![String::new(); visits.len()];
    for &visit in &page_order {
        let page = recorded[visit];
        pages[visit] = if !page.is_empty() && kept.insert(page) {
            page.to_string()
        } else {
            // A given page is never reserved, so it repeats neither a kept page
            // nor an earlier given one.
            loop {
                last_given += 1;
                let given = last_given.to_string();
                if !reserved.contains(given.as_str()) {
                    break given;
                }
            }
        };
    }

    let mut repaired: Vec<_> = visits.into_iter().zip(pages).collect();
    repaired.sort_by(|(_, a), (_, b)| compare_page_numbers(a, b));
    (1..)
        .zip(repaired)
        .map(|(position, ((path, file, page_in_file), page))| {
            // An integer page is the sheet number, wrapped to 32 bits.
            let sheet_number =
                page_as_integer(&page).map_or(position, |number| i64::from(number as i32));
            SavedSheetInstance {
                path,
                file,
                page_in_file,
                page,
                sheet_number,
            }
        })
        .collect()
}

fn load_saved_sheet_file(
    path: &Path,
    files: &mut Vec<SavedSheetFile>,
    by_canonical: &mut HashMap<PathBuf, usize>,
) -> Result<usize, StagedHierarchyError> {
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(StagedHierarchyError::Structure(
                SavedHierarchyError::Missing {
                    path: path.to_path_buf(),
                },
            ));
        }
        Err(error) => {
            return Err(StagedHierarchyError::Resolve {
                path: path.to_path_buf(),
                error,
            });
        }
    };
    if let Some(&index) = by_canonical.get(&canonical) {
        return Ok(index);
    }
    let content = read_consistent_with_stage(path).map_err(|error| StagedHierarchyError::Read {
        path: path.to_path_buf(),
        error: Box::new(error),
    })?;
    let tree = parse_sexp(&content).map_err(|error| invalid_sheet(path, error.to_string()))?;
    files.push(SavedSheetFile {
        path: path.to_path_buf(),
        canonical: canonical.clone(),
        content,
        tree,
    });
    by_canonical.insert(canonical, files.len() - 1);
    Ok(files.len() - 1)
}

/// Depth-first, parent before children, children in eeschema's
/// `SCH_SCREEN::GetSheets` order (x, then y, then uuid). Each visit is
/// (instance path, file index, page as written).
fn walk_saved_sheet(
    file: usize,
    path: String,
    page: Option<String>,
    ancestors: &mut Vec<usize>,
    files: &mut Vec<SavedSheetFile>,
    by_canonical: &mut HashMap<PathBuf, usize>,
    visits: &mut Vec<(String, usize, Option<String>)>,
) -> Result<(), StagedHierarchyError> {
    visits.push((path.clone(), file, page));
    let parent = files[file].path.clone();
    let invalid = |reason| invalid_sheet(&parent, reason);
    let mut children = Vec::new();
    for sheet in files[file].tree.find_all("sheet") {
        let uuid = sheet
            .find_str("uuid")
            .ok_or_else(|| invalid("a sheet block has no uuid".to_string()))?;
        let sheetfile = sheet
            .property_value("Sheetfile")
            .ok_or_else(|| invalid(format!("sheet {uuid} has no Sheetfile")))?;
        let at = sheet.find("at");
        let (Some(x), Some(y)) = (
            at.and_then(|at| at.get_f64(1)),
            at.and_then(|at| at.get_f64(2)),
        ) else {
            return Err(invalid(format!("sheet {uuid} has no position")));
        };
        // eeschema reads a sheet's page by its parent's path alone.
        let page = sheet
            .find("instances")
            .into_iter()
            .flat_map(|instances| instances.find_all("project"))
            .flat_map(|project| project.find_all("path"))
            .find(|p| p.get(1).and_then(SexpNode::as_str) == Some(path.as_str()))
            .and_then(|p| p.find_str("page"))
            .map(read_page_number);
        children.push((x, y, uuid.to_string(), sheetfile.to_string(), page));
    }
    children.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });
    let mut uuids = HashSet::new();
    if let Some(repeated) = children
        .iter()
        .find(|child| !uuids.insert(child.2.as_str()))
    {
        return Err(invalid(format!("sheet uuid {} appears twice", repeated.2)));
    }
    if !children.is_empty() && ancestors.len() > MAX_HIERARCHY_DEPTH {
        return Err(invalid(format!(
            "the hierarchy is deeper than {MAX_HIERARCHY_DEPTH} levels"
        )));
    }
    let directory = parent
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_path_buf();
    for (_, _, uuid, sheetfile, page) in children {
        let child = load_saved_sheet_file(&directory.join(&sheetfile), files, by_canonical)?;
        if ancestors.contains(&child) {
            return Err(invalid(format!(
                "sheet {uuid} places {sheetfile}, which contains this sheet"
            )));
        }
        ancestors.push(child);
        walk_saved_sheet(
            child,
            format!("{path}/{uuid}"),
            page,
            ancestors,
            files,
            by_canonical,
            visits,
        )?;
        ancestors.pop();
    }
    Ok(())
}

/// A saved page record as eeschema keeps it: carriage returns, line feeds,
/// tabs and spaces removed, and an empty record read as `#`.
pub fn read_page_number(page: &str) -> String {
    if page.is_empty() {
        return "#".to_string();
    }
    page.chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\t' | ' '))
        .collect()
}

/// The page as an `i64` when the whole text is a decimal integer, optionally
/// signed.
pub fn page_as_integer(page: &str) -> Option<i64> {
    page.parse().ok()
}

/// Orders sheet page numbers as eeschema does: integer pages first, by value,
/// then every other page in natural order.
pub fn compare_page_numbers(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::{Greater, Less};
    match (page_as_integer(a), page_as_integer(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Less,
        (None, Some(_)) => Greater,
        (None, None) => natural_compare(a, b),
    }
}

/// Case-sensitive natural order: ASCII digit runs met in both strings compare
/// by value, everything else by code point, and a prefix sorts first.
pub fn natural_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (mut a, mut b) = (a, b);
    loop {
        let (x, y) = match (a.chars().next(), b.chars().next()) {
            (Some(x), Some(y)) => (x, y),
            (x, y) => return x.is_some().cmp(&y.is_some()),
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (run_a, rest_a) = a.split_at(digits(a));
            let (run_b, rest_b) = b.split_at(digits(b));
            let (run_a, run_b) = (run_a.trim_start_matches('0'), run_b.trim_start_matches('0'));
            let order = run_a.len().cmp(&run_b.len()).then_with(|| run_a.cmp(run_b));
            if order.is_ne() {
                return order;
            }
            (a, b) = (rest_a, rest_b);
        } else if x != y {
            return x.cmp(&y);
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
        }
    }
}
