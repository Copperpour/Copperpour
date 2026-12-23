//! Served refusals of `create_schematic` (#1778).

use crate::issue_reporting::PendingReport;
use crate::mcp::handler::McpHandler;
use crate::test_support::{isolated_issue_reporter, served_call};
use crate::tools::ServerConfig;
use copperpour_tool_api::test_support::result_json;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

async fn create(path: &str) -> (bool, Value, Vec<PendingReport>) {
    let handler = McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = isolated_issue_reporter(&handler);
    let result = served_call(&handler, "create_schematic", json!({ "path": path })).await;
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    (
        result.is_error,
        result_json(&result),
        reporter.list_pending(),
    )
}

/// Every entry below `dir` with a file's content.
fn tree(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(tree(&path));
        }
        found.push((path.clone(), fs::read(&path).ok()));
    }
    found.sort();
    found
}

async fn assert_refused(dir: &Path, path: &str, kind: &str, diagnostic: &str) {
    let before = tree(dir);
    let (is_error, body, captured) = create(path).await;
    assert!(is_error, "{path}: {body}");
    assert_eq!(body["error"]["kind"], kind, "{path}: {body}");
    if kind == "invalid_argument" {
        assert_eq!(body["error"]["field"], "path", "{path}: {body}");
    }
    let message = body["message"].as_str().unwrap();
    assert!(message.contains(diagnostic), "{path}: {body}");
    assert!(captured.is_empty(), "{path}: {captured:?}");
    assert_eq!(tree(dir), before, "{path}");
}

#[tokio::test]
async fn an_unusable_path_is_refused_and_nothing_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("old.kicad_sch"), "keep me").unwrap();
    fs::write(dir.join("file"), "keep me too").unwrap();
    fs::create_dir(dir.join("folder.kicad_sch")).unwrap();
    let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();

    let long = format!("{}.kicad_sch", "x".repeat(300));
    // 255 is the longest name; KiCad's lock file needs 5 characters more.
    let no_lock = format!("{}.kicad_sch", "x".repeat(241));
    let cases = [
        (at("old.kicad_sch"), "conflict", "already exists"),
        (at("folder.kicad_sch"), "invalid_argument", "it is a folder"),
        (
            at("new.kicad_sch/"),
            "invalid_argument",
            "does not name a file",
        ),
        (at(".."), "invalid_argument", "does not name a file"),
        (String::new(), "invalid_argument", "does not name a file"),
        (at("none/a.kicad_sch"), "invalid_argument", "does not exist"),
        (
            at("none/b/a.kicad_sch"),
            "invalid_argument",
            "does not exist",
        ),
        (
            at("file/a.kicad_sch"),
            "invalid_argument",
            "is not a folder",
        ),
        (at(&no_lock), "invalid_argument", "with a valid file name"),
        (
            at("new.kicad_sch/."),
            "invalid_argument",
            "does not name a file",
        ),
        (at(&long), "invalid_argument", "with a valid file name"),
        (
            at("a\0b.kicad_sch"),
            "invalid_argument",
            "with a valid file name",
        ),
    ];
    for (path, kind, diagnostic) in cases {
        assert_refused(dir, &path, kind, diagnostic).await;
    }

    let (_, body, _) = create(&at("old.kicad_sch")).await;
    assert_eq!(body["error"]["paths"], json!([at("old.kicad_sch")]));
}

#[cfg(windows)]
#[tokio::test]
async fn a_name_windows_does_not_allow_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    for name in ["a?b.kicad_sch", "a?b\\c.kicad_sch"] {
        let advice = "with a valid file name";
        assert_refused(dir, &at(name), "invalid_argument", advice).await;
    }
    assert_refused(dir, &at("nul"), "conflict", "already exists").await;

    // Only the final move refuses a path over 260 characters.
    let deep = dir.join("d".repeat(120)).join("e".repeat(60));
    fs::create_dir_all(&deep).unwrap();
    let long = deep.join(format!("{}.kicad_sch", "x".repeat(90)));
    let long = long.to_str().unwrap();
    assert_refused(dir, long, "invalid_argument", "with a valid file name").await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cannot_be_written_is_refused() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("read-only");
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(folder.join("probe"), "").is_ok() {
        eprintln!("witness unavailable: mode bits did not prevent writing");
        return;
    }
    let path = folder.join("a.kicad_sch");
    let path = path.to_str().unwrap();
    assert_refused(dir.path(), path, "invalid_argument", "writable folder").await;
}

/// A folder reached through a link to itself is no refusal this tool explains.
#[cfg(unix)]
#[tokio::test]
async fn an_unexplained_failure_is_still_reported() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("loop");
    std::os::unix::fs::symlink(&link, &link).unwrap();
    let (is_error, body, captured) = create(link.join("a.kicad_sch").to_str().unwrap()).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert_eq!(captured.len(), 1, "{captured:?}");
    assert_eq!(
        captured[0].payload.tool.as_deref(),
        Some("create_schematic")
    );
}
