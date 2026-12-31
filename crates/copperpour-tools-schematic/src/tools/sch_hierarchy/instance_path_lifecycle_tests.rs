//! Sheet add, delete and duplicate keep each symbol's instance paths to the
//! sheets that place it (#478). The fixture and its KiCad netlist oracle are
//! described in `tests/fixtures/sheet_instance_paths/README.md`.
use crate::tools::{ServerConfig, sheet_instance_context, validate_sheet_instance_state};
use copperpour_schematic_editor as cse;
use copperpour_sexp::schematic::{HierarchicalSheetSpec, format_hierarchical_sheet};
use copperpour_sexp::{ItemAnchor, ItemId, SchematicCommand, SexpNode, commit_command, parse_sexp};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

// Identities from the fixture, as KiCad 10.0.6's netlist reports them.
const ROOT: &str = "d0dc0cde-fd00-4536-b512-b225e546d529";
const SHARED_B: &str = "960dfe25-e6b4-4474-bf97-e779fae4b5e1";
const MID: &str = "5c0eb261-ed77-46f8-b89a-8b0c68833e04";
/// Sheets the fixture deleted; paths naming them are stale.
const DELETED_CHILD: &str = "8cfbc41c-1769-4f0e-a76a-3a88df1bb62b";
const DELETED_LEAF: &str = "824b7475-7b88-4c1b-8c63-e9c488733098";

pub(super) fn project() -> (TempDir, PathBuf) {
    let source = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures/sheet_instance_paths");
    let tmp = TempDir::new().unwrap();
    for entry in std::fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".md") {
            continue;
        }
        std::fs::copy(entry.path(), tmp.path().join(name)).unwrap();
    }
    let root = tmp.path().join("demo.kicad_sch");
    (tmp, root)
}

pub(super) async fn served(tool: &str, arguments: Value) -> (bool, Value) {
    let handler = crate::test_handler(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: false,
    })
    .await
    .unwrap();
    let result = handler
        .handle_message(json!({"jsonrpc": "2.0", "id": 478, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}}))
        .await
        .unwrap()
        .result
        .unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    let body = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
    (result["isError"] == json!(true), body)
}

#[tokio::test]
async fn edit_sheet_rename_keeps_kicad_fields_autoplaced() {
    let (_tmp, root) = project();
    let before = std::fs::read_to_string(&root).unwrap();
    let (error, body) = served(
        "edit_sheet",
        json!({"schematic": root, "sheet_name": "Shared A", "new_name": "Shared X"}),
    )
    .await;
    assert!(!error, "{body}");
    assert_eq!(body["changed_fields"], json!(["name"]), "{body}");
    // KiCad's forced resave keeps the rest of the file byte-for-byte.
    let expected = before.replace(
        r#"(property "Sheetname" "Shared A""#,
        r#"(property "Sheetname" "Shared X""#,
    );
    let written = std::fs::read_to_string(&root).unwrap();
    let first_difference = written
        .lines()
        .zip(expected.lines())
        .find(|(written, expected)| written != expected);
    assert!(
        written == expected,
        "rename must preserve KiCad serialization; first differing lines (written, expected): {first_difference:?}"
    );
}

/// Every `(project, path)` each placed symbol records, sorted, by
/// reference. Read from the raw file rather than the editor model the
/// code under test uses.
fn recorded(file: &Path) -> Vec<(String, Vec<(String, String)>)> {
    let tree = parse_sexp(&std::fs::read_to_string(file).unwrap()).unwrap();
    tree.find_all("symbol")
        .into_iter()
        .filter(|symbol| symbol.find("lib_id").is_some())
        .map(|symbol| {
            let reference = symbol.property_value("Reference").unwrap().to_owned();
            let mut paths = Vec::new();
            // A symbol with no instances has no `(instances …)` block at all.
            let projects = symbol
                .find("instances")
                .map(|instances| instances.find_all("project"))
                .unwrap_or_default();
            for project in projects {
                let name = project.get(1).and_then(SexpNode::as_str).unwrap();
                for path in project.find_all("path") {
                    let path = path.get(1).and_then(SexpNode::as_str).unwrap();
                    paths.push((name.to_owned(), path.to_owned()));
                }
            }
            paths.sort();
            (reference, paths)
        })
        .collect()
}

fn demo(paths: &[String]) -> Vec<(String, String)> {
    let mut paths: Vec<_> = paths
        .iter()
        .map(|path| ("demo".to_owned(), path.clone()))
        .collect();
    paths.sort();
    paths
}

fn sheet_uuid(file: &Path, name: &str) -> String {
    cse::Schematic::load(file)
        .unwrap()
        .sheets
        .by_name(name)
        .unwrap()
        .uuid
        .clone()
}

/// The precondition every later Copperpour write to `file` checks.
fn writable(file: &Path) -> Result<(), String> {
    let mut schematic = cse::Schematic::load(file).unwrap();
    let context = sheet_instance_context(file, &mut schematic).map_err(|e| e.to_string())?;
    validate_sheet_instance_state(file, &schematic, &context).map_err(|e| e.to_string())
}

#[test]
fn the_fixture_starts_stale_where_the_readme_says() {
    let (tmp, _root) = project();
    let child = tmp.path().join("child.kicad_sch");
    let paths = &recorded(&child)[0].1;
    assert_eq!(paths.len(), 2);
    assert!(paths.iter().any(|(_, path)| path.ends_with(DELETED_CHILD)));
    assert!(writable(&child).unwrap_err().contains("stale"));
    assert!(writable(&tmp.path().join("shared.kicad_sch")).is_ok());
}

/// The readback a relink ends with, run against the file #478 wrote.
#[test]
fn readback_flags_a_child_the_hierarchy_does_not_place_as_recorded() {
    let (tmp, _root) = project();
    let child = tmp.path().join("child.kicad_sch");
    let live = format!("/{ROOT}/a92b6a1a-7166-40e6-b18f-7a9e05809f8e");
    let stale = format!("/{ROOT}/{DELETED_CHILD}");
    let verify = |link: super::ChildLink| {
        link.verify(&child, "demo", "add_hierarchical_sheet")
            .map(|error| match &error.content[0] {
                crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
                _ => panic!("expected text content"),
            })
    };

    // The file records exactly this set, but the hierarchy gives it only `live`.
    let error = verify(super::ChildLink::Exact(vec![live.clone(), stale])).unwrap();
    assert!(error.contains("mutation_outcome_uncertain"), "{error}");
    assert!(error.contains("hierarchy places the child"), "{error}");
    // The file does not record exactly the live set.
    let error = verify(super::ChildLink::Exact(vec![live.clone()])).unwrap();
    assert!(error.contains("do not record the expected"), "{error}");
    // Added paths only have to be present.
    assert!(verify(super::ChildLink::Added(vec![live])).is_none());
}

#[tokio::test]
async fn re_adding_a_sheet_keys_its_symbols_to_the_new_sheet_only() {
    let (tmp, root) = project();
    let child = tmp.path().join("child.kicad_sch");
    let schematic = root.display().to_string();

    let (failed, _) = served(
        "delete_sheet",
        json!({"schematic": schematic, "sheet_name": "Child"}),
    )
    .await;
    assert!(!failed);
    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": schematic, "sheet_file": "child.kicad_sch", "sheet_name": "Child"}),
    )
    .await;
    assert!(!failed, "{body}");

    let live = format!("/{ROOT}/{}", sheet_uuid(&root, "Child"));
    assert_eq!(recorded(&child), vec![("R1".to_owned(), demo(&[live]))]);
    assert_eq!(body["patched_symbol_instances"], json!(1));
    writable(&child).unwrap();
}

#[tokio::test]
async fn linking_a_file_drops_the_path_of_its_deleted_sheet() {
    let (tmp, root) = project();
    let leaf = tmp.path().join("leaf.kicad_sch");

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
    )
    .await;
    assert!(!failed, "{body}");

    let live = format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf"));
    assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&[live]))]);
    assert!(
        !std::fs::read_to_string(&leaf)
            .unwrap()
            .contains(DELETED_LEAF)
    );
    writable(&leaf).unwrap();
}

#[tokio::test]
async fn a_second_placement_keeps_the_first() {
    let (tmp, root) = project();
    let leaf = tmp.path().join("leaf.kicad_sch");
    let schematic = root.display().to_string();
    for name in ["Leaf A", "Leaf B"] {
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": schematic, "sheet_file": "leaf.kicad_sch", "sheet_name": name}),
        )
        .await;
        assert!(!failed, "{body}");
    }

    let live = [
        format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf A")),
        format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf B")),
    ];
    assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&live))]);
    writable(&leaf).unwrap();
}

#[tokio::test]
async fn deleting_one_placement_of_a_shared_file_unlinks_only_that_one() {
    let (tmp, root) = project();
    let shared = tmp.path().join("shared.kicad_sch");

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Shared A"}),
    )
    .await;
    assert!(!failed, "{body}");

    let live = format!("/{ROOT}/{SHARED_B}");
    assert_eq!(recorded(&shared), vec![("R2".to_owned(), demo(&[live]))]);
    assert_eq!(body["unlinked_symbol_instances"], json!(1));
    writable(&shared).unwrap();
}

#[tokio::test]
async fn deleting_the_last_placement_of_a_shared_file_drops_its_record() {
    let (tmp, root) = project();
    let shared = tmp.path().join("shared.kicad_sch");
    for name in ["Shared A", "Shared B"] {
        let (failed, body) = served(
            "delete_sheet",
            json!({"schematic": root.display().to_string(), "sheet_name": name}),
        )
        .await;
        assert!(!failed, "{body}");
    }

    assert_eq!(recorded(&shared), vec![("R2".to_owned(), Vec::new())]);
    // KiCad saves a symbol with no instances without an `(instances …)` block.
    assert!(!text_of(&shared).contains("(instances"));
}

#[tokio::test]
async fn deleting_the_last_placement_keeps_another_projects_records() {
    let (tmp, root) = project();
    let shared = tmp.path().join("shared.kicad_sch");
    // A second project's record on the same symbol.
    let source = text_of(&shared);
    let seed = SchematicCommand::ensure_symbol_instance_paths(
        &source,
        "other",
        &["/other-root".to_owned()],
        "Seed another project's record",
    )
    .unwrap()
    .unwrap();
    commit_command(&shared, &seed).unwrap();
    for name in ["Shared A", "Shared B"] {
        let (failed, body) = served(
            "delete_sheet",
            json!({"schematic": root.display().to_string(), "sheet_name": name}),
        )
        .await;
        assert!(!failed, "{body}");
    }

    assert_eq!(
        recorded(&shared),
        vec![(
            "R2".to_owned(),
            vec![("other".to_owned(), "/other-root".to_owned())]
        )]
    );
}

#[tokio::test]
async fn deleting_the_last_placement_keeps_a_record_of_another_hierarchy_under_the_same_name() {
    let (tmp, root) = project();
    let shared = tmp.path().join("shared.kicad_sch");
    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Shared A"}),
    )
    .await;
    assert!(!failed, "{body}");
    // A path under the same project name that this hierarchy does not place.
    let foreign = "/other-root/elsewhere".to_owned();
    let seed = SchematicCommand::ensure_symbol_instance_paths(
        &text_of(&shared),
        "demo",
        std::slice::from_ref(&foreign),
        "Seed a same-named hierarchy's record",
    )
    .unwrap()
    .unwrap();
    commit_command(&shared, &seed).unwrap();

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Shared B"}),
    )
    .await;
    assert!(!failed, "{body}");

    let records = recorded(&shared);
    assert!(
        records[0].1.contains(&("demo".to_owned(), foreign)),
        "{records:?}"
    );
}

/// `demo` in `proj/`, with its `Child` placement pointing at a file in `lib/`,
/// beside `proj/` rather than inside it.
#[tokio::test]
async fn deleting_the_only_placement_of_a_child_outside_the_folder_still_succeeds() {
    let (tmp, _root) = project();
    let proj = tmp.path().join("proj");
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    for name in [
        "demo.kicad_sch",
        "demo.kicad_pro",
        "shared.kicad_sch",
        "mid.kicad_sch",
        "leaf.kicad_sch",
    ] {
        std::fs::rename(tmp.path().join(name), proj.join(name)).unwrap();
    }
    let child = lib.join("child.kicad_sch");
    std::fs::rename(tmp.path().join("child.kicad_sch"), &child).unwrap();
    let root = proj.join("demo.kicad_sch");
    let text = text_of(&root);
    assert!(text.contains("\"child.kicad_sch\""));
    std::fs::write(
        &root,
        text.replacen("\"child.kicad_sch\"", "\"../lib/child.kicad_sch\"", 1),
    )
    .unwrap();
    let before = std::fs::read(&child).unwrap();

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Child"}),
    )
    .await;
    assert!(!failed, "{body}");

    assert!(
        cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("Child")
            .is_none()
    );
    // Outside the journal root, the child is left as it is.
    assert_eq!(std::fs::read(&child).unwrap(), before);
    assert_eq!(body["unlinked_symbol_instances"], json!(0));
}

/// As above, but a second placement in `proj/` keeps the child in use: the
/// child is still outside the journal root, so it is left alone and the
/// delete still succeeds.
#[tokio::test]
async fn deleting_one_placement_of_a_child_outside_the_folder_still_succeeds() {
    let (tmp, _root) = project();
    let proj = tmp.path().join("proj");
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    for name in [
        "demo.kicad_sch",
        "demo.kicad_pro",
        "shared.kicad_sch",
        "mid.kicad_sch",
        "leaf.kicad_sch",
    ] {
        std::fs::rename(tmp.path().join(name), proj.join(name)).unwrap();
    }
    let child = lib.join("child.kicad_sch");
    std::fs::rename(tmp.path().join("child.kicad_sch"), &child).unwrap();
    let root = proj.join("demo.kicad_sch");
    let text = text_of(&root).replacen("\"child.kicad_sch\"", "\"../lib/child.kicad_sch\"", 1);
    let block = format_hierarchical_sheet(HierarchicalSheetSpec {
        name: "Other",
        file: "../lib/child.kicad_sch",
        x: 150.0,
        y: 50.0,
        width: 80.0,
        height: 50.0,
        project_name: "demo",
        parent_instance_path: "/",
        page: "3",
    });
    let closing = text.rfind("\n)").unwrap();
    let mut text = text;
    text.insert_str(closing, &format!("\n{block}"));
    std::fs::write(&root, text).unwrap();
    let before = std::fs::read(&child).unwrap();

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Child"}),
    )
    .await;
    assert!(!failed, "{body}");

    let loaded = cse::Schematic::load(&root).unwrap();
    assert!(loaded.sheets.by_name("Child").is_none());
    assert!(loaded.sheets.by_name("Other").is_some());
    assert_eq!(std::fs::read(&child).unwrap(), before);
    assert_eq!(body["unlinked_symbol_instances"], json!(0));
}

/// The child sits inside `proj/` as a symlink to a file elsewhere. A symlink
/// cannot be a transaction target, so the child is left alone and the delete
/// still succeeds, as for a child outside the folder.
#[cfg(unix)]
#[tokio::test]
async fn deleting_the_only_placement_of_a_symlinked_child_still_succeeds() {
    let (tmp, _root) = project();
    let proj = tmp.path().join("proj");
    let real = tmp.path().join("real");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    for name in [
        "demo.kicad_sch",
        "demo.kicad_pro",
        "shared.kicad_sch",
        "mid.kicad_sch",
        "leaf.kicad_sch",
    ] {
        std::fs::rename(tmp.path().join(name), proj.join(name)).unwrap();
    }
    let target = real.join("child.kicad_sch");
    std::fs::rename(tmp.path().join("child.kicad_sch"), &target).unwrap();
    let link = proj.join("child.kicad_sch");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let root = proj.join("demo.kicad_sch");
    let before = std::fs::read(&target).unwrap();

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Child"}),
    )
    .await;
    assert!(!failed, "{body}");

    assert!(
        cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("Child")
            .is_none()
    );
    // The symlink's target is not written, and the record stays there.
    assert_eq!(std::fs::read(&target).unwrap(), before);
    assert_eq!(body["unlinked_symbol_instances"], json!(0));
}

/// A dropped child whose placed symbol has no UUID cannot be patched. The
/// delete is refused as `malformed_file` naming that child, and nothing is written.
#[tokio::test]
async fn a_dropped_child_that_cannot_be_patched_is_refused_as_malformed() {
    let (tmp, root) = project();
    let child = tmp.path().join("child.kicad_sch");
    let source = std::fs::read_to_string(&child).unwrap();
    let line = "\t\t(uuid \"38119943-fa8a-4220-a986-1a99959b5075\")\n";
    assert!(source.contains(line));
    std::fs::write(&child, source.replacen(line, "", 1)).unwrap();
    let child_before = std::fs::read(&child).unwrap();
    let root_before = std::fs::read(&root).unwrap();

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Child"}),
    )
    .await;
    assert!(failed, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(body.to_string().contains("child.kicad_sch"), "{body}");
    assert_eq!(std::fs::read(&child).unwrap(), child_before);
    assert_eq!(std::fs::read(&root).unwrap(), root_before);
}

#[tokio::test]
async fn deleting_the_only_placement_drops_its_record_from_the_file() {
    let (tmp, root) = project();
    let child = tmp.path().join("child.kicad_sch");

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Child"}),
    )
    .await;
    assert!(!failed, "{body}");

    assert!(recorded(&child).iter().all(|(_, paths)| paths.is_empty()));
    assert!(body["unlinked_symbol_instances"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn a_nested_sheet_is_keyed_from_the_root_through_its_parent() {
    let (tmp, _root) = project();
    let mid = tmp.path().join("mid.kicad_sch");
    let leaf = tmp.path().join("leaf.kicad_sch");

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": mid.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
    )
    .await;
    assert!(!failed, "{body}");

    let nested = sheet_uuid(&mid, "Leaf");
    let live = format!("/{ROOT}/{MID}/{nested}");
    assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&[live]))]);
    // The sheet itself is keyed to its parent's place, in the project.
    let sheet = cse::Schematic::load(&mid).unwrap();
    let sheet = sheet.sheets.by_name("Leaf").unwrap();
    assert_eq!(sheet.page("demo"), body["sheet"]["page"].as_str());
    let mid_source = std::fs::read_to_string(&mid).unwrap();
    assert!(mid_source.contains(&format!("(path \"/{ROOT}/{MID}\"")));
    assert!(!mid_source.contains("(project \"mid\""));
    // Only the root carries the hierarchy's page-1 footer.
    assert!(!mid_source.contains("(sheet_instances"));
    writable(&leaf).unwrap();
}

#[tokio::test]
async fn a_sheet_inside_a_reused_sheet_is_refused_before_writing() {
    let (tmp, _root) = project();
    let before: Vec<_> = ["demo", "shared", "leaf"]
        .iter()
        .map(|stem| std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap())
        .collect();

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": tmp.path().join("shared.kicad_sch").display().to_string(),
                   "sheet_file": "leaf.kicad_sch", "sheet_name": "Leaf"}),
    )
    .await;

    assert!(failed);
    assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
    assert!(body.to_string().contains("placed 2 times"), "{body}");
    for (stem, bytes) in ["demo", "shared", "leaf"].iter().zip(before) {
        assert_eq!(
            std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap(),
            bytes
        );
    }
}

#[tokio::test]
async fn a_project_root_without_a_uuid_still_takes_a_sheet() {
    let (tmp, root) = project();
    let source = std::fs::read_to_string(&root).unwrap();
    let line = format!("\t(uuid \"{ROOT}\")\n");
    assert!(source.contains(&line));
    std::fs::write(&root, source.replacen(&line, "", 1)).unwrap();

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
    )
    .await;
    assert!(!failed, "{body}");

    let added = cse::Schematic::load(&root).unwrap().uuid.unwrap();
    let live = format!("/{added}/{}", sheet_uuid(&root, "Leaf"));
    let leaf = tmp.path().join("leaf.kicad_sch");
    assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&[live]))]);
}

#[tokio::test]
async fn a_child_that_cannot_be_unlinked_does_not_block_the_delete() {
    let (tmp, root) = project();
    let shared = tmp.path().join("shared.kicad_sch");
    // A placed symbol without a UUID cannot be patched as an item.
    let source = std::fs::read_to_string(&shared).unwrap();
    let line = "\t\t(uuid \"8c85d931-4026-450e-8014-055842798091\")\n";
    assert!(source.contains(line));
    std::fs::write(&shared, source.replacen(line, "", 1)).unwrap();
    let before = std::fs::read(&shared).unwrap();

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "Shared A"}),
    )
    .await;
    assert!(!failed, "{body}");

    assert!(
        cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("Shared A")
            .is_none()
    );
    assert_eq!(std::fs::read(&shared).unwrap(), before);
    assert_eq!(body["unlinked_symbol_instances"], json!(0));
}

#[tokio::test]
async fn a_project_name_naming_another_project_is_refused_before_writing() {
    let (tmp, root) = project();
    let before: Vec<_> = ["demo", "leaf"]
        .iter()
        .map(|stem| std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap())
        .collect();

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf", "project_name": "other"}),
    )
    .await;

    assert!(failed);
    assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
    assert_eq!(body["error"]["field"], json!("project_name"));
    for (stem, bytes) in ["demo", "leaf"].iter().zip(before) {
        assert_eq!(
            std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap(),
            bytes
        );
    }
}

#[tokio::test]
async fn an_unreadable_sheet_keeps_paths_that_cannot_be_proven_stale() {
    let (tmp, root) = project();
    std::fs::remove_file(tmp.path().join("mid.kicad_sch")).unwrap();
    let leaf = tmp.path().join("leaf.kicad_sch");

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
    )
    .await;
    assert!(!failed, "{body}");

    let kept = [
        format!("/{ROOT}/{DELETED_LEAF}"),
        format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf")),
    ];
    assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&kept))]);
}

#[tokio::test]
async fn a_duplicate_is_keyed_to_its_own_sheet_only() {
    let (tmp, root) = project();

    let (failed, body) = served(
        "duplicate_sheet",
        json!({"schematic": root.display().to_string(), "source_sheet_name": "Child",
                   "new_sheet_name": "Copy", "new_file": "copy.kicad_sch"}),
    )
    .await;
    assert!(!failed, "{body}");

    let copy = tmp.path().join("copy.kicad_sch");
    let live = format!("/{ROOT}/{}", sheet_uuid(&root, "Copy"));
    assert_eq!(recorded(&copy), vec![("R1".to_owned(), demo(&[live]))]);
    writable(&copy).unwrap();
}

// ─── The files below a placed or deleted sheet (#126) ──────────────────

/// The nested fixture (`tests/fixtures/annotate_nested_hierarchy/README.md`):
/// the root places `bank.kicad_sch` as north and south, and that file
/// places `cell.kicad_sch` as east and west, so each bank symbol records
/// two paths and each cell symbol four, under the project `nested_pages`.
fn nested_project() -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let source = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures/annotate_nested_hierarchy");
    let tmp = TempDir::new().unwrap();
    for entry in std::fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".md") {
            continue;
        }
        std::fs::copy(entry.path(), tmp.path().join(name)).unwrap();
    }
    let root = tmp.path().join("nested_pages.kicad_sch");
    let bank = tmp.path().join("bank.kicad_sch");
    let cell = tmp.path().join("cell.kicad_sch");
    (tmp, root, bank, cell)
}

const NESTED_ROOT: &str = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c";
const NORTH: &str = "8cca053b-d9dc-44e3-a2d7-e24a663aa548";
const SOUTH: &str = "ed5b7508-65bd-450d-b053-99de75ca07ff";
const EAST: &str = "380650f1-fcab-4acf-8bbe-d7c7771fd834";
const WEST: &str = "69a89bb1-464e-4f4e-948b-24cc8540975b";
const BANK_SYMBOLS: usize = 7;
const CELL_SYMBOLS: usize = 8;

fn text_of(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap()
}

/// Every `placement/leaf`.
fn under(placements: &[String], leaves: &[&str]) -> Vec<String> {
    placements
        .iter()
        .flat_map(|placement| leaves.iter().map(move |leaf| format!("{placement}/{leaf}")))
        .collect()
}

/// Each of `file`'s `count` symbols records exactly `paths` under the
/// nested project.
fn each_records(file: &Path, count: usize, paths: &[String]) {
    let mut wanted: Vec<_> = paths
        .iter()
        .map(|path| ("nested_pages".to_owned(), path.clone()))
        .collect();
    wanted.sort();
    let recorded = recorded(file);
    assert_eq!(recorded.len(), count, "{}", file.display());
    for (reference, paths) in recorded {
        assert_eq!(paths, wanted, "{reference} in {}", file.display());
    }
}

/// Place `bank.kicad_sch` once more on the root, as `name`.
async fn place_bank(root: &Path, name: &str) -> (bool, Value) {
    served(
        "add_hierarchical_sheet",
        json!({"schematic": root.display().to_string(), "sheet_file": "bank.kicad_sch",
                   "sheet_name": name, "x": 100.0, "y": 100.0}),
    )
    .await
}

/// `junk.kicad_sch` in `tmp`: a file cut off after its first line, which
/// KiCad never writes, so no fixture can hold one.
fn junk_file(tmp: &Path) -> &'static str {
    std::fs::write(tmp.join("junk.kicad_sch"), "(kicad_sch (version 20260306)").unwrap();
    "junk.kicad_sch"
}

/// Point bank's east at the junk file; west still places cell. Returns
/// bank's text.
fn break_east(tmp: &Path, bank: &Path) -> String {
    let junk = junk_file(tmp);
    let text = text_of(bank).replacen("\"cell.kicad_sch\"", &format!("\"{junk}\""), 1);
    std::fs::write(bank, &text).unwrap();
    text
}

#[tokio::test]
async fn placing_a_file_that_holds_sheets_records_every_file_below_it() {
    let (_tmp, root, bank, cell) = nested_project();
    let (failed, body) = place_bank(&root, "middle").await;
    assert!(!failed, "{body}");
    assert_eq!(
        body["patched_symbol_instances"],
        BANK_SYMBOLS + CELL_SYMBOLS,
        "{body}"
    );
    let placements = [
        format!("{NESTED_ROOT}/{NORTH}"),
        format!("{NESTED_ROOT}/{SOUTH}"),
        format!("{NESTED_ROOT}/{}", sheet_uuid(&root, "middle")),
    ];
    each_records(&bank, BANK_SYMBOLS, &placements);
    each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST, WEST]));
    writable(&bank).unwrap();
    writable(&cell).unwrap();
}

#[tokio::test]
async fn re_adding_a_sheet_keys_every_file_below_it_to_the_new_sheet() {
    let (_tmp, root, bank, cell) = nested_project();
    // south removed from the root alone, as an editor that knows nothing
    // of the records removes it: bank's and cell's symbols keep its paths.
    let command =
        SchematicCommand::delete_item(&text_of(&root), ItemId::new(SOUTH).unwrap(), "Delete south")
            .unwrap();
    commit_command(&root, &command).unwrap();
    assert!(
        recorded(&cell)
            .iter()
            .all(|(_, paths)| paths.iter().any(|(_, path)| path.contains(SOUTH))),
        "the stale paths the add has to drop"
    );

    let (failed, body) = place_bank(&root, "south").await;
    assert!(!failed, "{body}");
    let south = sheet_uuid(&root, "south");
    assert_ne!(south, SOUTH, "a re-added sheet has a uuid of its own");
    let placements = [
        format!("{NESTED_ROOT}/{NORTH}"),
        format!("{NESTED_ROOT}/{south}"),
    ];
    each_records(&bank, BANK_SYMBOLS, &placements);
    each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST, WEST]));
    writable(&bank).unwrap();
    writable(&cell).unwrap();
}

#[tokio::test]
async fn deleting_a_sheet_unlinks_every_file_below_it() {
    let (_tmp, root, bank, cell) = nested_project();
    // north, not south: each Reference property shows south's designator,
    // eeschema's first instance in page order, and a record has to keep
    // naming it for the file to stay writable.
    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "north"}),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(
        body["unlinked_symbol_instances"],
        BANK_SYMBOLS + CELL_SYMBOLS,
        "{body}"
    );
    let placements = [format!("{NESTED_ROOT}/{SOUTH}")];
    each_records(&bank, BANK_SYMBOLS, &placements);
    each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST, WEST]));
    writable(&bank).unwrap();
    writable(&cell).unwrap();
}

#[tokio::test]
async fn a_file_below_the_placed_sheet_that_cannot_be_read_refuses_the_placement() {
    let (tmp, root, bank, cell) = nested_project();
    let bank_text = break_east(tmp.path(), &bank);
    let (root_before, cell_before) = (text_of(&root), text_of(&cell));

    let (failed, body) = place_bank(&root, "middle").await;
    assert!(failed, "{body}");
    assert!(body.to_string().contains("junk.kicad_sch"), "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    let paths = body["error"]["paths"].as_array().unwrap();
    assert!(
        paths.len() == 1 && paths[0].as_str().unwrap().ends_with("junk.kicad_sch"),
        "{body}"
    );
    assert_eq!(text_of(&root), root_before, "nothing was written");
    assert_eq!(text_of(&bank), bank_text);
    assert_eq!(text_of(&cell), cell_before);
}

#[tokio::test]
async fn deleting_a_sheet_unlinks_the_files_below_it_that_can_be_read() {
    let (tmp, root, bank, cell) = nested_project();
    break_east(tmp.path(), &bank);
    let cell_before = text_of(&cell);

    let (failed, body) = served(
        "delete_sheet",
        json!({"schematic": root.display().to_string(), "sheet_name": "south"}),
    )
    .await;
    assert!(!failed, "{body}");
    // bank's live paths are known, since the root's walk stops at bank;
    // cell's are not, since that walk meets the unreadable file, so cell
    // keeps its paths, as any file whose hierarchy cannot be read in full.
    assert_eq!(body["unlinked_symbol_instances"], BANK_SYMBOLS, "{body}");
    each_records(&bank, BANK_SYMBOLS, &[format!("{NESTED_ROOT}/{NORTH}")]);
    assert_eq!(text_of(&cell), cell_before);
}

#[tokio::test]
async fn a_sheet_that_would_place_its_parent_is_refused() {
    let (tmp, root) = project();
    let mid = tmp.path().join("mid.kicad_sch");
    let (root_before, mid_before) = (text_of(&root), text_of(&mid));

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": mid.display().to_string(), "sheet_file": "demo.kicad_sch",
                   "sheet_name": "Loop"}),
    )
    .await;
    assert!(failed, "{body}");
    assert!(body.to_string().contains("its own parent"), "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "sheet_file", "{body}");
    assert_eq!(text_of(&root), root_before);
    assert_eq!(text_of(&mid), mid_before);
}

#[tokio::test]
async fn a_repoint_onto_the_parents_ancestor_is_typed_and_writes_nothing() {
    let (_tmp, root, bank, _cell) = nested_project();
    let (root_before, bank_before) = (text_of(&root), text_of(&bank));

    let (failed, body) = served(
        "edit_sheet",
        json!({"schematic": bank, "sheet_name": "east",
                   "new_file": "nested_pages.kicad_sch"}),
    )
    .await;
    assert!(failed, "{body}");
    assert!(body.to_string().contains("its own parent"), "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "new_file", "{body}");
    assert_eq!(text_of(&root), root_before);
    assert_eq!(text_of(&bank), bank_before);
}

#[tokio::test]
async fn a_repoint_onto_an_unreadable_hierarchy_is_typed_and_writes_nothing() {
    let (tmp, root, bank, _cell) = nested_project();
    let spare = tmp.path().join("spare.kicad_sch");
    std::fs::copy(&bank, &spare).unwrap();
    break_east(tmp.path(), &spare);
    let root_before = text_of(&root);

    let (failed, body) = served(
        "edit_sheet",
        json!({"schematic": root, "sheet_name": "south", "new_file": "spare.kicad_sch"}),
    )
    .await;
    assert!(failed, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    let paths = body["error"]["paths"].as_array().unwrap();
    assert!(
        paths.len() == 1 && paths[0].as_str().unwrap().ends_with("junk.kicad_sch"),
        "{body}"
    );
    assert_eq!(text_of(&root), root_before);
}

#[tokio::test]
async fn a_directory_as_the_child_sheet_is_an_invalid_argument() {
    let (tmp, root) = project();
    std::fs::create_dir(tmp.path().join("folder.kicad_sch")).unwrap();
    let root_before = text_of(&root);

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": root, "sheet_file": "folder.kicad_sch", "sheet_name": "Folder"}),
    )
    .await;
    assert!(failed, "{body}");
    assert!(body.to_string().contains("not a regular file"), "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "sheet_file", "{body}");
    assert_eq!(text_of(&root), root_before);
}

/// A file outside the folder cannot join the transaction, so it is left as it
/// is, and the sheet above it is still duplicated.
#[tokio::test]
async fn duplicating_a_sheet_leaves_a_file_outside_the_folder_alone() {
    let (_tmp, root, bank, cell) = nested_project();
    let lib = TempDir::new().unwrap();
    let outside = lib.path().join("cell.kicad_sch");
    std::fs::rename(&cell, &outside).unwrap();
    let relative = format!(
        "\"../{}/cell.kicad_sch\"",
        lib.path().file_name().unwrap().to_string_lossy()
    );
    std::fs::write(
        &bank,
        text_of(&bank).replace("\"cell.kicad_sch\"", &relative),
    )
    .unwrap();
    let before = text_of(&outside);

    let (failed, body) = served(
        "duplicate_sheet",
        json!({"schematic": root.display().to_string(), "source_sheet_name": "north",
                   "new_sheet_name": "Copy", "new_file": "copy.kicad_sch"}),
    )
    .await;
    assert!(!failed, "{body}");
    assert!(bank.with_file_name("copy.kicad_sch").is_file());
    assert_eq!(text_of(&outside), before);
}

#[tokio::test]
async fn a_missing_child_file_is_file_not_found() {
    let (tmp, root) = project();
    std::fs::remove_file(tmp.path().join("mid.kicad_sch")).unwrap();
    let root_before = text_of(&root);

    for (tool, arguments) in [
        (
            "duplicate_sheet",
            json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Copy", "new_file": "copy.kicad_sch"}),
        ),
        (
            "import_sheet_pins",
            json!({"schematic": root, "sheet_name": "Mid"}),
        ),
    ] {
        let (failed, body) = served(tool, arguments).await;
        assert!(failed, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
        assert!(
            body["error"]["path"]
                .as_str()
                .unwrap()
                .ends_with("mid.kicad_sch"),
            "{tool}: {body}"
        );
        assert_eq!(text_of(&root), root_before, "{tool}");
    }
    assert!(!tmp.path().join("copy.kicad_sch").exists());
}

/// No tool builds a chain this deep, since `add_hierarchical_sheet`
/// refuses a parent past the limit; the files are the blank template with
/// the sheet block the tool writes, from `format_hierarchical_sheet`.
#[tokio::test]
async fn a_hierarchy_past_the_depth_limit_below_the_placed_sheet_is_refused() {
    let (tmp, root) = project();
    let last = super::MAX_HIERARCHY_DEPTH + 1;
    for index in 0..=last {
        let mut text = crate::tools::blank_schematic_template();
        if index < last {
            let block = format_hierarchical_sheet(HierarchicalSheetSpec {
                name: "next",
                file: &format!("chain{}.kicad_sch", index + 1),
                x: 50.0,
                y: 50.0,
                width: 80.0,
                height: 50.0,
                project_name: "demo",
                parent_instance_path: "/",
                page: "2",
            });
            let closing = text.rfind("\n)").unwrap();
            text.insert_str(closing, &format!("\n{block}"));
        }
        std::fs::write(tmp.path().join(format!("chain{index}.kicad_sch")), text).unwrap();
    }
    let root_before = text_of(&root);

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({"schematic": root.display().to_string(), "sheet_file": "chain0.kicad_sch",
                   "sheet_name": "Chain"}),
    )
    .await;
    assert!(failed, "{body}");
    assert!(body.to_string().contains("deeper"), "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(text_of(&root), root_before);
}

/// Where the root's walk cannot read the whole hierarchy, nothing proves a
/// path stale, so each file below keeps what it records and gains the new
/// paths, one per placement below the new sheet.
#[tokio::test]
async fn placing_a_file_adds_paths_where_the_hierarchy_cannot_be_read_in_full() {
    let (tmp, root, bank, cell) = nested_project();
    // south removed from the root alone, so bank and cell keep its paths;
    // then a sheet on the root naming the junk file, which the root's walk
    // cannot read.
    let without_south =
        SchematicCommand::delete_item(&text_of(&root), ItemId::new(SOUTH).unwrap(), "Delete south")
            .unwrap();
    commit_command(&root, &without_south).unwrap();
    let junk = format_hierarchical_sheet(HierarchicalSheetSpec {
        name: "junk",
        file: junk_file(tmp.path()),
        x: 150.0,
        y: 150.0,
        width: 80.0,
        height: 50.0,
        project_name: "nested_pages",
        parent_instance_path: NESTED_ROOT,
        page: "9",
    });
    let with_junk =
        SchematicCommand::insert_item(&text_of(&root), junk, ItemAnchor::BeforeFooter, "Junk")
            .unwrap();
    commit_command(&root, &with_junk).unwrap();

    let (failed, body) = place_bank(&root, "middle").await;
    assert!(!failed, "{body}");
    assert_eq!(
        body["patched_symbol_instances"],
        BANK_SYMBOLS + CELL_SYMBOLS,
        "{body}"
    );
    let middle = [format!("{NESTED_ROOT}/{}", sheet_uuid(&root, "middle"))];
    let kept = [
        format!("{NESTED_ROOT}/{NORTH}"),
        format!("{NESTED_ROOT}/{SOUTH}"),
    ];
    each_records(&bank, BANK_SYMBOLS, &[kept.as_slice(), &middle].concat());
    each_records(
        &cell,
        CELL_SYMBOLS,
        &[under(&kept, &[EAST, WEST]), under(&middle, &[EAST, WEST])].concat(),
    );
}

#[tokio::test]
async fn edit_sheet_new_file_relinks_both_old_and_new_files() {
    let (tmp, root) = project();
    let shared = tmp.path().join("shared.kicad_sch");
    let leaf = tmp.path().join("leaf.kicad_sch");
    let shared_a = sheet_uuid(&root, "Shared A");

    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Shared A",
            "new_file": "leaf.kicad_sch"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["changed"], json!(true), "{body}");
    assert_eq!(body["sheet"]["file"], json!("leaf.kicad_sch"), "{body}");
    // R2 loses its Shared A path and R3 takes it in place of the deleted sheet.
    assert_eq!(body["relinked_symbol_instances"], json!(2), "{body}");

    assert_eq!(
        recorded(&shared),
        vec![("R2".to_owned(), demo(&[format!("/{ROOT}/{SHARED_B}")]))]
    );
    assert_eq!(
        recorded(&leaf),
        vec![("R3".to_owned(), demo(&[format!("/{ROOT}/{shared_a}")]))]
    );
    assert!(!text_of(&leaf).contains(DELETED_LEAF));
    writable(&shared).unwrap();
    writable(&leaf).unwrap();

    for file in [&shared, &leaf] {
        let (failed, body) = served(
            "add_schematic_net_label",
            json!({
                "schematic": file.display().to_string(),
                "net": "SIG",
                "x": 50.8,
                "y": 50.8
            }),
        )
        .await;
        assert!(!failed, "{}: {body}", file.display());
    }
}

#[tokio::test]
async fn nested_parent_defaults_project_name_across_edit_hierarchy_and_renumber() {
    let (tmp, _root) = project();
    let mid = tmp.path().join("mid.kicad_sch");
    let (failed, added) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": mid.display().to_string(),
            "sheet_file": "leaf.kicad_sch",
            "sheet_name": "Leaf"
        }),
    )
    .await;
    assert!(!failed, "{added}");
    let expected_page = added["sheet"]["page"].clone();
    assert!(expected_page.is_string(), "{added}");

    let (failed, edited) = served(
        "edit_sheet",
        json!({
            "schematic": mid.display().to_string(),
            "sheet_name": "Leaf",
            "new_name": "Leaf Renamed"
        }),
    )
    .await;
    assert!(!failed, "{edited}");
    assert_eq!(edited["sheet"]["page"], expected_page, "{edited}");

    let (failed, tree) = served(
        "get_sheet_hierarchy",
        json!({ "schematic": mid.display().to_string() }),
    )
    .await;
    assert!(!failed, "{tree}");
    assert_eq!(tree["children"][0]["page"], expected_page, "{tree}");

    let (failed, renumbered) = served(
        "renumber_sheet_pages",
        json!({ "schematic": mid.display().to_string() }),
    )
    .await;
    assert!(!failed, "{renumbered}");
    let written = std::fs::read_to_string(&mid).unwrap();
    assert!(
        written.contains("(dnp no)\n\t\t(fields_autoplaced yes)"),
        "renumber_sheet_pages must keep the KiCad sheet flag after dnp"
    );
    let leaf_uuid = sheet_uuid(&mid, "Leaf Renamed");
    assert_eq!(
        renumbered["pages"][0]["path"],
        json!(format!("/{ROOT}/{MID}/{leaf_uuid}")),
        "{renumbered}"
    );
    let saved_mid = cse::Schematic::load(&mid).unwrap();
    let leaf_sheet = saved_mid.sheets.by_name("Leaf Renamed").unwrap();
    assert_eq!(
        leaf_sheet.page_at("demo", &format!("/{ROOT}/{MID}")),
        Some("2")
    );
    assert_eq!(leaf_sheet.page("mid"), None);
}

#[tokio::test]
async fn edit_sheet_new_file_relinks_every_file_below_both_targets_including_shared_descendant() {
    let (tmp, root, bank, cell) = nested_project();
    // `alt.kicad_sch` also places `cell.kicad_sch` as `east` and `west`.
    let alt = tmp.path().join("alt.kicad_sch");
    std::fs::write(&alt, text_of(&bank)).unwrap();
    let alt_east = sheet_uuid(&alt, "east");
    let alt_west = sheet_uuid(&alt, "west");

    // Repoint `north` (not `south`: each `Reference` in `bank` and `cell`
    // shows `south`'s designator, so `south` must stay for `writable` to pass)
    // from `bank.kicad_sch` to `alt.kicad_sch`.
    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_name": "north",
            "new_file": "alt.kicad_sch"
        }),
    )
    .await;
    assert!(!failed, "{body}");

    each_records(&bank, BANK_SYMBOLS, &[format!("{NESTED_ROOT}/{SOUTH}")]);
    each_records(&alt, BANK_SYMBOLS, &[format!("{NESTED_ROOT}/{NORTH}")]);
    each_records(
        &cell,
        CELL_SYMBOLS,
        &[
            under(&[format!("{NESTED_ROOT}/{SOUTH}")], &[EAST, WEST]),
            under(&[format!("{NESTED_ROOT}/{NORTH}")], &[&alt_east, &alt_west]),
        ]
        .concat(),
    );
    writable(&bank).unwrap();
    writable(&cell).unwrap();
}

#[tokio::test]
async fn edit_sheet_new_file_leaves_unplaced_old_file_untouched() {
    let (tmp, root) = project();
    let child = tmp.path().join("child.kicad_sch");
    let leaf = tmp.path().join("leaf.kicad_sch");
    let child_before = std::fs::read(&child).unwrap();
    let child_uuid = sheet_uuid(&root, "Child");

    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Child",
            "new_file": "leaf.kicad_sch"
        }),
    )
    .await;
    assert!(!failed, "{body}");

    assert_eq!(std::fs::read(&child).unwrap(), child_before);
    assert_eq!(body["relinked_symbol_instances"], json!(1), "{body}");
    assert_eq!(
        recorded(&leaf),
        vec![("R3".to_owned(), demo(&[format!("/{ROOT}/{child_uuid}")]))]
    );
    writable(&leaf).unwrap();
}

#[tokio::test]
async fn edit_sheet_new_file_inside_reused_parent_updates_all_placements() {
    let (tmp, _root, bank, cell) = nested_project();
    let spare = tmp.path().join("spare.kicad_sch");
    std::fs::write(&spare, text_of(&cell)).unwrap();

    // Repoint `west` (keeping `east`, whose `south/east` designators match
    // `cell.kicad_sch`'s `Reference` properties) to `spare.kicad_sch`.
    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": bank.display().to_string(),
            "sheet_name": "west",
            "new_file": "spare.kicad_sch"
        }),
    )
    .await;
    assert!(!failed, "{body}");

    let placements = [
        format!("{NESTED_ROOT}/{NORTH}"),
        format!("{NESTED_ROOT}/{SOUTH}"),
    ];
    each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST]));
    each_records(&spare, CELL_SYMBOLS, &under(&placements, &[WEST]));
    writable(&cell).unwrap();
}

#[tokio::test]
async fn edit_sheet_new_file_refuses_invalid_missing_cyclic_unreadable_or_wrong_project_without_writing()
 {
    let (tmp, root) = project();
    let mid = tmp.path().join("mid.kicad_sch");
    let shared = tmp.path().join("shared.kicad_sch");
    let leaf = tmp.path().join("leaf.kicad_sch");

    // Create a sub-sheet that places `demo.kicad_sch` to test multi-hop cycle.
    let loop_sub = tmp.path().join("loop_sub.kicad_sch");
    let mut loop_text = crate::tools::blank_schematic_template();
    let block = format_hierarchical_sheet(HierarchicalSheetSpec {
        name: "back",
        file: "demo.kicad_sch",
        x: 50.0,
        y: 50.0,
        width: 80.0,
        height: 50.0,
        project_name: "demo",
        parent_instance_path: "/",
        page: "2",
    });
    let closing = loop_text.rfind("\n)").unwrap();
    loop_text.insert_str(closing, &format!("\n{block}"));
    std::fs::write(&loop_sub, loop_text).unwrap();

    // Create a sub-sheet that points to an unreadable junk file.
    let bad_parent = tmp.path().join("bad_parent.kicad_sch");
    let mut bad_text = crate::tools::blank_schematic_template();
    let bad_block = format_hierarchical_sheet(HierarchicalSheetSpec {
        name: "broken",
        file: junk_file(tmp.path()),
        x: 50.0,
        y: 50.0,
        width: 80.0,
        height: 50.0,
        project_name: "demo",
        parent_instance_path: "/",
        page: "2",
    });
    let closing = bad_text.rfind("\n)").unwrap();
    bad_text.insert_str(closing, &format!("\n{bad_block}"));
    std::fs::write(&bad_parent, bad_text).unwrap();

    // Create a directory named like a schematic to test non-regular file refusal.
    std::fs::create_dir(tmp.path().join("dir.kicad_sch")).unwrap();

    let snapshot = || {
        [&root, &mid, &shared, &leaf, &loop_sub, &bad_parent]
            .into_iter()
            .map(|p| std::fs::read(p).unwrap())
            .collect::<Vec<_>>()
    };
    let before = snapshot();

    for (args, expected_kind, expected_field, expected_msg) in [
        (
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "missing.kicad_sch", "new_name": "ShouldNotWrite"}),
            Some("invalid_argument"),
            Some("new_file"),
            Some("does not exist"),
        ),
        (
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "../escape.kicad_sch"}),
            Some("invalid_argument"),
            Some("new_file"),
            None,
        ),
        (
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "demo.kicad_sch"}),
            Some("invalid_argument"),
            Some("new_file"),
            None,
        ),
        (
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "dir.kicad_sch"}),
            Some("invalid_argument"),
            Some("new_file"),
            Some("not a regular file"),
        ),
        (
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "loop_sub.kicad_sch"}),
            None,
            None,
            None,
        ),
        (
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "bad_parent.kicad_sch"}),
            None,
            None,
            None,
        ),
        (
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "leaf.kicad_sch", "project_name": "other"}),
            Some("invalid_argument"),
            Some("project_name"),
            None,
        ),
    ] {
        let (failed, body) = served("edit_sheet", args.clone()).await;
        assert!(failed, "{args}: {body}");
        if let Some(kind) = expected_kind {
            assert_eq!(body["error"]["kind"], json!(kind), "{args}: {body}");
        }
        if let Some(field) = expected_field {
            assert_eq!(body["error"]["field"], json!(field), "{args}: {body}");
        }
        if let Some(msg) = expected_msg {
            assert!(body.to_string().contains(msg), "{args}: {body}");
        }
        assert_eq!(snapshot(), before, "nothing written for {args}");
    }
}

#[tokio::test]
async fn edit_sheet_new_file_refuses_kicad_editor_lock_without_writing() {
    let (tmp, root) = project();
    let shared = tmp.path().join("shared.kicad_sch");
    let leaf = tmp.path().join("leaf.kicad_sch");
    let before: Vec<_> = [&root, &shared, &leaf]
        .into_iter()
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    std::fs::write(tmp.path().join("~demo.kicad_sch.lck"), "").unwrap();

    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Shared A",
            "new_file": "leaf.kicad_sch"
        }),
    )
    .await;
    assert!(failed, "{body}");
    assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
    let after: Vec<_> = [&root, &shared, &leaf]
        .into_iter()
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    assert_eq!(after, before);
}

#[tokio::test]
async fn edit_sheet_new_file_succeeds_when_old_file_is_missing_on_disk() {
    let (tmp, root) = project();
    let child = tmp.path().join("child.kicad_sch");
    let leaf = tmp.path().join("leaf.kicad_sch");
    std::fs::remove_file(&child).unwrap();
    let child_uuid = sheet_uuid(&root, "Child");

    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Child",
            "new_file": "leaf.kicad_sch"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(
        recorded(&leaf),
        vec![("R3".to_owned(), demo(&[format!("/{ROOT}/{child_uuid}")]))]
    );
    writable(&leaf).unwrap();
}

#[tokio::test]
async fn edit_sheet_new_file_adds_paths_when_sibling_hierarchy_is_unreadable() {
    let (tmp, root) = project();
    std::fs::remove_file(tmp.path().join("mid.kicad_sch")).unwrap();
    let leaf = tmp.path().join("leaf.kicad_sch");
    let shared = tmp.path().join("shared.kicad_sch");
    let shared_before = std::fs::read(&shared).unwrap();
    let shared_a = sheet_uuid(&root, "Shared A");

    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Shared A",
            "new_file": "leaf.kicad_sch"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    // Because `mid.kicad_sch` is missing, `live_paths_of` is `None`:
    // `leaf` keeps its existing path and gains `Shared A`, while `shared`
    // keeps its paths until the hierarchy is readable in full.
    assert_eq!(
        recorded(&leaf),
        vec![(
            "R3".to_owned(),
            demo(&[
                format!("/{ROOT}/{DELETED_LEAF}"),
                format!("/{ROOT}/{shared_a}"),
            ])
        )]
    );
    assert_eq!(std::fs::read(&shared).unwrap(), shared_before);
}

#[tokio::test]
async fn edit_sheet_and_renumber_refuse_wrong_project_name_and_reused_renumber() {
    let (tmp, root) = project();
    let mid = tmp.path().join("mid.kicad_sch");
    let (failed, _) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": mid.display().to_string(),
            "sheet_file": "leaf.kicad_sch",
            "sheet_name": "Leaf"
        }),
    )
    .await;
    assert!(!failed);
    let mid_before = std::fs::read(&mid).unwrap();

    let (failed, body) = served(
        "edit_sheet",
        json!({
            "schematic": mid.display().to_string(),
            "sheet_name": "Leaf",
            "new_name": "Other",
            "project_name": "wrong"
        }),
    )
    .await;
    assert!(failed, "{body}");
    assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
    assert_eq!(body["error"]["field"], json!("project_name"), "{body}");
    assert_eq!(std::fs::read(&mid).unwrap(), mid_before);

    let (failed, body) = served(
        "renumber_sheet_pages",
        json!({
            "schematic": mid.display().to_string(),
            "project_name": "wrong"
        }),
    )
    .await;
    assert!(failed, "{body}");
    assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
    assert_eq!(body["error"]["field"], json!("project_name"), "{body}");
    assert_eq!(std::fs::read(&mid).unwrap(), mid_before);

    // Removing an unrelated sibling does not break `edit_sheet` without `new_file`
    // or `get_sheet_hierarchy` on the root.
    std::fs::remove_file(tmp.path().join("child.kicad_sch")).unwrap();
    let (failed, edited) = served(
        "edit_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Mid",
            "new_name": "Mid Renamed"
        }),
    )
    .await;
    assert!(!failed, "{edited}");
    assert_eq!(edited["sheet"]["page"], json!("5"), "{edited}");

    let (failed, tree) = served(
        "get_sheet_hierarchy",
        json!({ "schematic": root.display().to_string() }),
    )
    .await;
    assert!(!failed, "{tree}");
    assert_eq!(tree["children"][2]["error"], "child file not found on disk");
    assert_eq!(tree["children"][0]["page"], json!("5"), "{tree}");
    assert_eq!(
        tree["children"][0]["children"][0]["page"],
        json!("6"),
        "{tree}"
    );

    // Calling `renumber_sheet_pages` on a reused child sheet is refused.
    let (_tmp2, _root2, bank, _cell) = nested_project();
    let bank_before = std::fs::read(&bank).unwrap();
    let (failed, body) = served(
        "renumber_sheet_pages",
        json!({ "schematic": bank.display().to_string() }),
    )
    .await;
    assert!(failed, "{body}");
    assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
    assert!(body.to_string().contains("placed 2 times"), "{body}");
    assert_eq!(std::fs::read(&bank).unwrap(), bank_before);
}

#[tokio::test]
async fn add_and_duplicate_nested_sheets_allocate_project_wide_free_pages() {
    let (tmp, root) = project();
    let mid = tmp.path().join("mid.kicad_sch");

    // `demo.kicad_sch` already uses pages 2 (Child), 3 (Shared A),
    // 4 (Shared B) and 5 (Mid). Adding Leaf inside `mid.kicad_sch` must
    // get page 6, not collide with page 2.
    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": mid.display().to_string(),
            "sheet_file": "leaf.kicad_sch",
            "sheet_name": "Leaf"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["sheet"]["page"], json!("6"), "{body}");
    let mid_sch = cse::Schematic::load(&mid).unwrap();
    assert_eq!(
        mid_sch
            .sheets
            .by_name("Leaf")
            .unwrap()
            .page_at("demo", &format!("/{ROOT}/{MID}")),
        Some("6")
    );

    // Adding a sibling sheet to the root must skip page 6 used inside `mid`.
    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_file": "extra.kicad_sch",
            "sheet_name": "Extra"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["sheet"]["page"], json!("7"), "{body}");

    // Duplicating `Leaf` inside `mid.kicad_sch` must skip page 7 used on the root.
    let (failed, body) = served(
        "duplicate_sheet",
        json!({
            "schematic": mid.display().to_string(),
            "source_sheet_name": "Leaf",
            "new_sheet_name": "Leaf Copy",
            "new_file": "leaf_copy.kicad_sch"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["sheet"]["page"], json!("8"), "{body}");
    let mid_sch = cse::Schematic::load(&mid).unwrap();
    assert_eq!(
        mid_sch
            .sheets
            .by_name("Leaf Copy")
            .unwrap()
            .page_at("demo", &format!("/{ROOT}/{MID}")),
        Some("8")
    );
}

#[tokio::test]
async fn add_hierarchical_sheet_fills_gaps_and_skips_reused_child_and_duplicate_pages() {
    // `annotate_nested_hierarchy` has pages:
    //   root: south=2, north=10
    //   bank (reused): east={3, 12}, west={4, 11}
    // First free positive page >= 2 is 5 (not 11, which collides with west under north).
    let (_tmp, root, _bank, _cell) = nested_project();
    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_file": "aux_a.kicad_sch",
            "sheet_name": "Aux A"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["sheet"]["page"], json!("5"), "{body}");

    // Fill the rest of the gap (6, 7, 8, 9), then verify the next page skips
    // north=10 AND bank's reused-child pages west=11, east=12 -> gets 13.
    for (idx, expected) in ["6", "7", "8", "9", "13"].into_iter().enumerate() {
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_file": format!("aux_{idx}.kicad_sch"),
                "sheet_name": format!("Aux {idx}")
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!(expected), "{body}");
    }

    // Duplicate existing pages: if a hierarchy already has two sheets claiming page 2,
    // a newly added nested sheet still skips 2..=4 and picks the first free page (5).
    let (tmp2, root2) = project();
    let mid2 = tmp2.path().join("mid.kicad_sch");
    let root_text = std::fs::read_to_string(&root2).unwrap();
    // Change Mid's page from "5" to "2" to create a pre-existing duplicate page "2".
    let dup_text = root_text.replacen("(page \"5\")", "(page \"2\")", 1);
    assert_ne!(root_text, dup_text);
    std::fs::write(&root2, dup_text).unwrap();

    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": mid2.display().to_string(),
            "sheet_file": "leaf.kicad_sch",
            "sheet_name": "Leaf"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["sheet"]["page"], json!("5"), "{body}");
}

#[tokio::test]
async fn add_hierarchical_sheet_refuses_cyclic_missing_and_reused_hierarchies() {
    // 1. Cyclic hierarchy (`demo -> mid -> demo`) must be refused before writing.
    {
        let (tmp, root) = project();
        let mid = tmp.path().join("mid.kicad_sch");
        let mid_text = std::fs::read_to_string(&mid).unwrap();
        let cycle_block = format_hierarchical_sheet(HierarchicalSheetSpec {
            name: "BackToRoot",
            file: "demo.kicad_sch",
            x: 25.4,
            y: 25.4,
            width: 25.4,
            height: 12.7,
            project_name: "demo",
            parent_instance_path: &format!("/{ROOT}/{MID}"),
            page: "6",
        });
        let cmd = SchematicCommand::insert_item(
            &mid_text,
            cycle_block,
            ItemAnchor::BeforeFooter,
            "Insert cycle for test",
        )
        .unwrap();
        let (cyclic_mid, _) = super::prepare_command(&mid, &mid_text, &cmd).unwrap();
        std::fs::write(&mid, &cyclic_mid).unwrap();
        let root_before = std::fs::read(&root).unwrap();

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_file": "new_sheet.kicad_sch",
                "sheet_name": "NewSheet"
            }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
        assert!(
            body.to_string().to_lowercase().contains("cycle"),
            "expected cycle error, got: {body}"
        );
        assert_eq!(std::fs::read(&root).unwrap(), root_before);
        assert!(!tmp.path().join("new_sheet.kicad_sch").exists());
    }

    // 2. Missing sibling sheet when adding to a nested parent is refused with conflict.
    {
        let (tmp, _root) = project();
        let mid = tmp.path().join("mid.kicad_sch");
        std::fs::remove_file(tmp.path().join("child.kicad_sch")).unwrap();
        let mid_before = std::fs::read(&mid).unwrap();

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": mid.display().to_string(),
                "sheet_file": "leaf.kicad_sch",
                "sheet_name": "Leaf"
            }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
        assert_eq!(std::fs::read(&mid).unwrap(), mid_before);
    }

    // 3. Reused child parent (`bank.kicad_sch` placed twice) is refused with invalid_argument.
    {
        let (_tmp, _root, bank, _cell) = nested_project();
        let bank_before = std::fs::read(&bank).unwrap();

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": bank.display().to_string(),
                "sheet_file": "extra.kicad_sch",
                "sheet_name": "Extra"
            }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(std::fs::read(&bank).unwrap(), bank_before);
    }
}

#[test]
fn verify_committed_sheet_reports_uncertain_on_wrong_page_or_missing_sheet() {
    let (_tmp, root) = project();
    let child_uuid = sheet_uuid(&root, "Child");
    let root_path = format!("/{ROOT}");

    // Child records page "2"; expecting "2" succeeds and returns its committed JSON.
    let ok = super::verify_committed_sheet(
        &root,
        &child_uuid,
        "demo",
        &root_path,
        "2",
        "add_hierarchical_sheet",
    )
    .unwrap();
    assert_eq!(ok["page"], json!("2"));

    // If the committed file recorded page "2" (what `main` wrote) when "6" was expected,
    // readback reports `mutation_outcome_uncertain`.
    let err = super::verify_committed_sheet(
        &root,
        &child_uuid,
        "demo",
        &root_path,
        "6",
        "add_hierarchical_sheet",
    )
    .unwrap_err();
    let raw = serde_json::to_value(&err).unwrap();
    let body: Value = serde_json::from_str(raw["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        body["error"]["kind"],
        json!("mutation_outcome_uncertain"),
        "{body}"
    );

    // Missing sheet UUID on readback also reports `mutation_outcome_uncertain`.
    let missing = super::verify_committed_sheet(
        &root,
        "00000000-0000-0000-0000-000000000000",
        "demo",
        &root_path,
        "6",
        "add_hierarchical_sheet",
    )
    .unwrap_err();
    let raw = serde_json::to_value(&missing).unwrap();
    let body: Value = serde_json::from_str(raw["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        body["error"]["kind"],
        json!("mutation_outcome_uncertain"),
        "{body}"
    );
}

#[tokio::test]
async fn page_allocation_handles_multi_top_level_sheets_legacy_records_and_non_numeric_pages() {
    // 1. Multi-top-level-sheet project: pages used by a second top-level sheet
    //    (including its own `sheet_instances` page) are skipped, and an unreadable
    //    second top-level sheet refuses the write.
    let (tmp, root) = project();
    let second = tmp.path().join("second.kicad_sch");
    let second_text =
        super::ensure_hierarchy_root_footer(&copperpour_sexp::schematic::format_blank_schematic())
            .unwrap()
            .replacen("(page \"1\")", "(page \"6\")", 1);
    assert!(second_text.contains("(page \"6\")"), "{second_text}");
    std::fs::write(&second, &second_text).unwrap();
    let second_uuid = cse::Schematic::load(&second).unwrap().uuid.unwrap();
    let pro_path = tmp.path().join("demo.kicad_pro");
    let mut settings: Value =
        serde_json::from_str(&std::fs::read_to_string(&pro_path).unwrap()).unwrap();
    settings["schematic"]["top_level_sheets"] = json!([
        { "uuid": ROOT, "name": "demo", "filename": "demo.kicad_sch" },
        { "uuid": second_uuid, "name": "second", "filename": "second.kicad_sch" }
    ]);
    std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    // demo uses 2..=5, second's own sheet_instances claims 6 -> new sheet gets 7.
    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_file": "extra.kicad_sch",
            "sheet_name": "Extra"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["sheet"]["page"], json!("7"), "{body}");

    // Making the second top-level sheet unreadable refuses adding to root without writing.
    std::fs::write(&second, "(kicad_sch broken").unwrap();
    let root_before = std::fs::read(&root).unwrap();
    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": root.display().to_string(),
            "sheet_file": "extra2.kicad_sch",
            "sheet_name": "Extra2"
        }),
    )
    .await;
    assert!(failed, "{body}");
    assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
    assert_eq!(std::fs::read(&root).unwrap(), root_before);

    // 2. Legacy `(project "" (path "/" (page "2")))` and non-numeric/zero pages:
    //    legacy page "2" is respected, while "2a" and "0" are safely ignored.
    let (tmp2, root2) = project();
    let root2_text = std::fs::read_to_string(&root2)
        .unwrap()
        .replacen(
            &format!("(project \"demo\"\n\t\t\t\t(path \"/{ROOT}\"\n\t\t\t\t\t(page \"2\")"),
            "(project \"\"\n\t\t\t\t(path \"/\"\n\t\t\t\t\t(page \"2\")",
            1,
        )
        .replacen("(page \"3\")", "(page \"2a\")", 1)
        .replacen("(page \"4\")", "(page \"0\")", 1);
    std::fs::write(&root2, &root2_text).unwrap();
    let mid2 = tmp2.path().join("mid.kicad_sch");

    // Used positive pages are now {2 (legacy), 5 (Mid)}, so first free is 3.
    let (failed, body) = served(
        "add_hierarchical_sheet",
        json!({
            "schematic": mid2.display().to_string(),
            "sheet_file": "leaf.kicad_sch",
            "sheet_name": "Leaf"
        }),
    )
    .await;
    assert!(!failed, "{body}");
    assert_eq!(body["sheet"]["page"], json!("3"), "{body}");
}
