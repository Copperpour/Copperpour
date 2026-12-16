use super::*;
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
use std::sync::Arc;

// KiCad 10.0.8 wrote this from the stock Hirose FH12-24S; provenance in
// tests/fixtures/rename_footprint_kicad10.README.md.
const SOURCE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rename_footprint_source_kicad10.kicad_mod"
);
const NAME: &str = "Hirose_FH12-24S-0.5SH_1x24-1MP_P0.50mm_Horizontal";

const OTHER: &str = "(footprint \"Other\"\n\t(version 20260206)\n\t(layer \"F.Cu\")\n)\n";

fn test_ctx() -> ToolContext {
    ToolContext::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::<crate::tools::Standalone>::empty()),
    )
}

/// A library named `folder` holding `files` (name without extension, content).
fn library(folder: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join(folder);
    std::fs::create_dir(&library).unwrap();
    for (name, content) in files {
        std::fs::write(library.join(format!("{name}.kicad_mod")), content).unwrap();
    }
    (dir, library)
}

/// The library's files, sorted by name.
fn files(library: &Path) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = std::fs::read_dir(library)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&path).unwrap())
        })
        .collect();
    files.sort();
    files
}

async fn delete(library: &Path, name: &str) -> (bool, serde_json::Value) {
    let result = handle_delete_footprint(
        &json!({ "library_path": library, "footprint_name": name }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    (
        result.is_error,
        serde_json::from_str(&text).unwrap_or(json!({ "text": text })),
    )
}

/// The footprint's file is removed, as KiCad's `FP_CACHE::Remove` removes it,
/// and the library's other footprints stay as they were. The answer names the
/// removed file and says what still names the footprint.
#[tokio::test]
async fn a_footprint_is_removed_from_its_library() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE), ("Other", OTHER)]);
    let (is_error, body) = delete(&library, NAME).await;
    assert!(!is_error, "{body}");
    assert_eq!(
        files(&library),
        [("Other.kicad_mod".to_string(), OTHER.to_string())]
    );
    assert_eq!(body["name"], NAME, "{body}");
    assert_eq!(
        body["removed_path"],
        library
            .join(format!("{NAME}.kicad_mod"))
            .display()
            .to_string()
    );
    assert!(
        body["kept_references"]
            .as_str()
            .is_some_and(|note| note.contains("set_symbol_properties")),
        "{body}"
    );
}

/// A name the library does not have, one that differs only in case (which a
/// case-insensitive filesystem would open as the other footprint's file), a
/// folder that is not a `.pretty` library, and a missing library are refused,
/// and nothing is removed.
#[tokio::test]
async fn what_is_not_a_footprint_of_the_library_is_refused() {
    let (_dir, pretty) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let before = files(&pretty);
    for (name, field, reason) in [
        ("Missing", "footprint_name", "no footprint 'Missing'"),
        (
            "hirose_fh12-24s-0.5sh_1x24-1mp_p0.50mm_horizontal",
            "footprint_name",
            "differs only in case",
        ),
    ] {
        let (is_error, body) = delete(&pretty, name).await;
        assert!(is_error, "{name}: {body}");
        assert_eq!(body["error"]["field"], field, "{name}: {body}");
        assert!(body.to_string().contains(reason), "{name}: {body}");
        assert_eq!(files(&pretty), before, "{name}");
    }

    let (_other, folder) = library("Connectors", &[(NAME, SOURCE)]);
    let (is_error, body) = delete(&folder, NAME).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["field"], "library_path", "{body}");
    assert!(
        body.to_string().contains("not a .pretty directory"),
        "{body}"
    );
    assert_eq!(files(&folder).len(), 1);

    let (is_error, body) = delete(&pretty.with_file_name("Gone.pretty"), NAME).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
}

/// A footprint saved after `delete_footprint` read it is kept, with what was
/// saved, and the call reports the conflict.
#[tokio::test]
async fn a_footprint_saved_meanwhile_is_kept() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let saved = SOURCE.replace("(layer \"F.Cu\")", "(layer \"F.Cu\")\n\t(descr \"saved\")");
    assert_ne!(saved, SOURCE);
    copperpour_sexp::writer::test_hooks::save_before_compare(
        &library.join(format!("{NAME}.kicad_mod")),
        saved.clone(),
    );
    let (is_error, body) = delete(&library, NAME).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(files(&library), [(format!("{NAME}.kicad_mod"), saved)]);
}

/// A server with every toolset loaded, as a client reaches it.
async fn served_handler() -> crate::mcp::handler::McpHandler {
    crate::test_handler(ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-test-1188.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

/// `delete_footprint` through `tools/call`: whether the answer is an error,
/// and its body.
async fn served_delete(
    handler: &crate::mcp::handler::McpHandler,
    arguments: serde_json::Value,
) -> (bool, serde_json::Value) {
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1188,
            "method": "tools/call",
            "params": { "name": "delete_footprint", "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = reply.result.expect("tools/call returned a JSON-RPC result");
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    (
        result["isError"].as_bool().unwrap_or(false),
        serde_json::from_str::<serde_json::Value>(text).unwrap_or(json!({ "text": text })),
    )
}

/// Through `tools/call`, as a client sees it: an argument the schema does not
/// have and a missing library are refused and the footprint kept; a valid call
/// removes it.
#[tokio::test]
async fn served_delete_footprint_refuses_what_it_cannot_delete() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let handler = served_handler().await;
    let call = |arguments| served_delete(&handler, arguments);
    let (is_error, body) = call(json!({
        "library_path": library,
        "footprint_name": NAME,
        "force": true
    }))
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "force", "{body}");
    assert_eq!(files(&library).len(), 1);

    let (is_error, body) = call(json!({
        "library_path": library.with_file_name("Gone.pretty"),
        "footprint_name": NAME
    }))
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(files(&library).len(), 1);

    let (is_error, body) = call(json!({ "library_path": library, "footprint_name": NAME })).await;
    assert!(!is_error, "{body}");
    assert!(files(&library).is_empty());
}

/// A library folder the system will not list is a handler error through
/// `tools/call`, and the footprint is kept.
#[cfg(unix)]
#[tokio::test]
async fn served_a_library_that_cannot_be_listed_keeps_its_footprints() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let before = files(&library);
    // Write and search, but no read: the folder cannot be listed.
    std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o300)).unwrap();
    // A user the system lets list it anyway (root) cannot see the failure.
    if std::fs::read_dir(&library).is_ok() {
        std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: this user can list a folder without read permission");
        return;
    }
    let handler = served_handler().await;
    let (is_error, body) = served_delete(
        &handler,
        json!({ "library_path": library, "footprint_name": NAME }),
    )
    .await;
    std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    // The permission refusal itself, not some other failure on the way.
    assert!(
        body["error"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("Permission denied")),
        "{body}"
    );
    assert_eq!(files(&library), before);
}

/// A footprint file the system will not read is a handler error through
/// `tools/call`, and it is kept: what was not read is not removed.
#[cfg(unix)]
#[tokio::test]
async fn served_a_footprint_that_cannot_be_read_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let before = files(&library);
    let file = library.join(format!("{NAME}.kicad_mod"));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    // A user the system lets read it anyway (root) cannot see the failure.
    if std::fs::read(&file).is_ok() {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        eprintln!("skipped: this user can read a file without read permission");
        return;
    }
    let handler = served_handler().await;
    let (is_error, body) = served_delete(
        &handler,
        json!({ "library_path": library, "footprint_name": NAME }),
    )
    .await;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    // The permission refusal itself, not some other failure on the way.
    assert!(
        body["error"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("Permission denied")),
        "{body}"
    );
    assert_eq!(files(&library), before);
}

/// A read-only footprint file is refused on Windows, where KiCad's
/// `wxRemoveFile` fails for it (and Rust's `remove_file` would not), and
/// removed elsewhere, as KiCad removes it.
#[tokio::test]
async fn a_read_only_file_is_kept_only_where_kicad_keeps_it() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let before = files(&library);
    let file = library.join(format!("{NAME}.kicad_mod"));
    let mut read_only = std::fs::metadata(&file).unwrap().permissions();
    read_only.set_readonly(true);
    std::fs::set_permissions(&file, read_only).unwrap();
    let (is_error, body) = delete(&library, NAME).await;
    if cfg!(windows) {
        let mut writable = std::fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        std::fs::set_permissions(&file, writable).unwrap();
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(body.to_string().contains("read only"), "{body}");
        assert_eq!(files(&library), before);
    } else {
        assert!(!is_error, "{body}");
        assert!(files(&library).is_empty());
    }
}

/// A library folder the system will not remove from, which KiCad refuses as
/// not writable, is refused and the footprint kept.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_the_system_will_not_remove_from_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let before = files(&library);
    std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o555)).unwrap();
    // A user the system lets write anyway (root) cannot see the refusal.
    let probe = library.join("probe");
    if std::fs::File::create(&probe).is_ok() {
        std::fs::remove_file(&probe).unwrap();
        std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: this user can write a read-only folder");
        return;
    }
    let (is_error, body) = delete(&library, NAME).await;
    std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("read only"), "{body}");
    assert_eq!(files(&library), before);
}

/// Only regular `*.kicad_mod` files are footprints, as KiCad lists them: a
/// folder with that name is not one, nor, where names are case-sensitive, a
/// file whose extension differs in case.
#[tokio::test]
async fn only_what_kicad_lists_is_a_footprint() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    std::fs::create_dir(library.join("Folder.kicad_mod")).unwrap();
    let (is_error, body) = delete(&library, "Folder").await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["field"], "footprint_name", "{body}");
    assert!(library.join("Folder.kicad_mod").is_dir());

    std::fs::write(library.join("Upper.KICAD_MOD"), OTHER).unwrap();
    let (is_error, body) = delete(&library, "Upper").await;
    assert_eq!(is_error, !cfg!(windows), "{body}");
    assert_eq!(library.join("Upper.KICAD_MOD").exists(), !cfg!(windows));
}

/// A footprint file another program removed after the library was listed is
/// `file_not_found`, and one removed after `delete_footprint` read it is a
/// `conflict`: neither removal was this call's.
#[tokio::test]
async fn a_footprint_removed_meanwhile_is_refused() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let refusal = read_footprint(&library.join("Gone.kicad_mod"))
        .unwrap()
        .unwrap_err();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&refusal).as_deref(),
        Some("file_not_found"),
        "{:?}",
        refusal.content
    );

    copperpour_sexp::writer::test_hooks::remove_before_compare(
        &library.join(format!("{NAME}.kicad_mod")),
    );
    let (is_error, body) = delete(&library, NAME).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert!(files(&library).is_empty());
}

/// While another `rename_footprint` or `delete_footprint` call holds the
/// library, a delete waits and removes nothing; once the library is released,
/// it completes.
#[test]
fn a_delete_waits_for_another_call_on_the_library() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let held = copperpour_sexp::lock_folder_exclusive(&library).unwrap();
    let waiting = library.clone();
    let call = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(delete(&waiting, NAME))
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !call.is_finished(),
        "the delete did not wait for the library"
    );
    assert_eq!(files(&library).len(), 1);
    drop(held);
    let (is_error, body) = call.join().unwrap();
    assert!(!is_error, "{body}");
    assert!(files(&library).is_empty());
}

/// The system's refusals to remove a file are read-only refusals: a folder
/// without write permission, and a read-only filesystem, as the system
/// reports it.
#[test]
fn a_read_only_filesystem_is_a_read_only_refusal() {
    use std::io::{Error, ErrorKind};
    assert!(refused_as_read_only(&Error::from(
        ErrorKind::PermissionDenied
    )));
    assert!(refused_as_read_only(&Error::from(
        ErrorKind::ReadOnlyFilesystem
    )));
    // `EROFS`, which `unlink` returns on a read-only mount.
    #[cfg(unix)]
    assert!(refused_as_read_only(&Error::from_raw_os_error(30)));
    assert!(!refused_as_read_only(&Error::from(ErrorKind::NotFound)));
}

/// A directory sync that fails after the file is gone leaves the removal's
/// durability unknown: the call says so rather than reporting a failure.
#[tokio::test]
async fn a_failure_after_the_removal_is_an_uncertain_outcome() {
    let (_dir, library) = library("Connectors.pretty", &[(NAME, SOURCE)]);
    let file = library.join(format!("{NAME}.kicad_mod"));
    copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&file);
    let (is_error, body) = delete(&library, NAME).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(files(&library).is_empty());
}
