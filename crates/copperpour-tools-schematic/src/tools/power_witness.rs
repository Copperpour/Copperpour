use crate::mcp::handler::McpHandler;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub struct Witness {
    dir: tempfile::TempDir,
    pub path: PathBuf,
}

impl Witness {
    pub fn new(case: &str) -> Self {
        let fixture = Path::new("power_driver_priority_kicad10")
            .join(case)
            .join("ERC_same_name_local_global_power_port.kicad_sch");
        Self::from_fixture(&fixture)
    }

    pub fn from_fixture(fixture: &Path) -> Self {
        let file = fixture.file_name().unwrap();
        let fixture = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
            .join("tests/fixtures")
            .join(fixture);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(file);
        fs::copy(&fixture, &path).unwrap();
        let child = fixture.with_file_name("B.kicad_sch");
        if child.is_file() {
            fs::copy(child, dir.path().join("B.kicad_sch")).unwrap();
        }
        Self { dir, path }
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

    pub async fn call(
        &self,
        handler: &McpHandler<impl crate::tools::ContextFlavor>,
        tool: &str,
        mut args: Value,
    ) -> (bool, Value) {
        args["schematic"] = json!(self.path);
        let reply = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "method": "tools/call", "id": 823,
                "params": { "name": tool, "arguments": args }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let text = reply["content"][0]["text"].as_str().unwrap();
        (
            reply["isError"] == true,
            serde_json::from_str(text).unwrap(),
        )
    }

    pub async fn ok(
        &self,
        handler: &McpHandler<impl crate::tools::ContextFlavor>,
        tool: &str,
        args: Value,
    ) -> Value {
        let (error, body) = self.call(handler, tool, args).await;
        assert!(!error, "{tool}: {body}");
        body
    }
}

pub fn rows(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

pub fn string_column<'a>(value: &'a Value, key: &str) -> Vec<&'a str> {
    let mut column: Vec<_> = rows(value)
        .iter()
        .map(|row| row[key].as_str().unwrap())
        .collect();
    column.sort_unstable();
    column
}
