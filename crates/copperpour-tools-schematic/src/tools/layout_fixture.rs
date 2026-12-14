use crate::mcp::handler::McpHandler;
use copperpour_sexp::schematic::read_schematic;
use copperpour_sexp::SexpNode;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
pub const TOOL: &str = "compare_schematic_layout";
pub struct Sheet {
    pub dir: tempfile::TempDir,
    pub path: PathBuf,
}

impl Sheet {
    pub fn input(relative: &str) -> Self {
        Self::copy(
            &Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
                .join("tests/fixtures")
                .join(relative),
        )
    }

    pub fn copy(source: &Path) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(source.file_name().unwrap());
        fs::copy(source, &path).unwrap();
        let project = source.with_extension("kicad_pro");
        if project.exists() {
            fs::copy(project, path.with_extension("kicad_pro")).unwrap();
        }
        Self { dir, path }
    }

    pub fn fork(&self) -> Self {
        Self::copy(&self.path)
    }

    pub fn bytes(&self) -> Vec<u8> {
        fs::read(&self.path).unwrap()
    }

    pub fn tree(&self) -> SexpNode {
        read_schematic(&self.path).unwrap().1
    }

    pub fn files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<_> = fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name().into(), fs::read(entry.path()).unwrap())
            })
            .collect();
        files.sort();
        files
    }
}

pub async fn rpc(
    handler: &McpHandler<impl crate::tools::ContextFlavor>,
    name: &str,
    arguments: Value,
) -> (bool, Value) {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 775, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let text = response["content"][0]["text"].as_str().unwrap();
    (
        response["isError"] == true,
        serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    )
}

pub async fn call(
    handler: &McpHandler<impl crate::tools::ContextFlavor>,
    sheet: &Sheet,
    name: &str,
    mut args: Value,
) -> (bool, Value) {
    args["schematic"] = json!(sheet.path);
    rpc(handler, name, args).await
}

pub async fn ok(
    handler: &McpHandler<impl crate::tools::ContextFlavor>,
    sheet: &Sheet,
    name: &str,
    args: Value,
) -> Value {
    let (error, body) = call(handler, sheet, name, args).await;
    assert!(!error, "{name}: {body}");
    body
}

pub fn assert_verdict(result: &Value, expected: &str) {
    assert_eq!(result["verdict"], expected, "{result}");
}
pub fn symbol_uuid(sheet: &Sheet, reference: &str) -> String {
    let tree = sheet.tree();
    copperpour_sexp::schematic::extract_symbol_instances(&tree)
        .into_iter()
        .find(|inst| inst.reference == reference)
        .unwrap()
        .uuid
        .unwrap()
}

pub const PROJECT: &str = "layout_properties_kicad10/base/sparse.kicad_pro";

pub fn snapshot(revision: &str) -> Sheet {
    let mut sheet = Sheet::input(&format!(
        "layout_project_variables_kicad10/{revision}/sparse.kicad_sch"
    ));
    // macOS can put temporary files below the /var symlink.
    sheet.path = sheet.path.canonicalize().unwrap();
    fs::copy(
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
            .join("tests/fixtures")
            .join(PROJECT),
        sheet.path.with_extension("kicad_pro"),
    )
    .unwrap();
    sheet
}

pub fn sibling(current: &Sheet, previous: &Sheet) -> PathBuf {
    let backup = current.path.with_file_name("sparse-before.kicad_sch");
    fs::copy(&previous.path, &backup).unwrap();
    backup
}

pub async fn compare_backup(
    handler: &McpHandler<impl crate::tools::ContextFlavor>,
    current: &Sheet,
    backup: &Path,
) -> Value {
    let files = current.files();
    let args = json!({"baseline": backup});
    let result = ok(handler, current, TOOL, args.clone()).await;
    assert_eq!(ok(handler, current, TOOL, args).await, result);
    assert_eq!(current.files(), files);
    result
}

pub fn assert_unproved_datasheet(result: &Value, sheet: &Sheet) {
    assert_verdict(result, "blocked");
    assert_eq!(
        result["reasons"],
        json!([format!(
            "symbol {} (R1) cannot establish unchanged field \"Datasheet\": an unresolved expression has changed saved inputs",
            symbol_uuid(sheet, "R1"),
        )]),
        "{result}"
    );
}
