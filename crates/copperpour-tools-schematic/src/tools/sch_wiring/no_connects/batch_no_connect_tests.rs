use crate::tools::ToolContext;
use crate::tools::sch_wiring::tools;
use serde_json::json;

use std::io::Write;
use std::sync::Arc;

const SCH: &str = "(kicad_sch\n  (version 20260306)\n  (generator \"eeschema\")\n  (uuid \"root\")\n  (paper \"A4\")\n  (lib_symbols)\n  (sheet_instances (path \"/\" (page \"1\")))\n)\n";

async fn run(positions: serde_json::Value) -> (String, serde_json::Value) {
    let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
    f.write_all(SCH.as_bytes()).unwrap();
    f.flush().unwrap();
    let def = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "batch_add_no_connect")
        .unwrap();
    let cfg = crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: false,
    };
    let ctx = Arc::new(ToolContext::<crate::tools::Standalone>::new(
        cfg,
        Arc::new(crate::router::ToolRouter::empty()),
    ));
    let args = json!({ "schematic": f.path().to_str().unwrap(), "positions": positions });
    let res = (def.handler)(&args, ctx).await.unwrap();
    let crate::mcp::protocol::ToolContent::Text { text } = &res.content[0] else {
        panic!("expected text content")
    };
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    (std::fs::read_to_string(f.path()).unwrap(), body)
}

#[tokio::test]
async fn writes_every_flag_in_one_pass() {
    let (out, body) = run(json!([{"x": 10.0, "y": 20.0}, {"x": 30.0, "y": 40.0}])).await;
    assert_eq!(body["added_count"], 2);
    assert_eq!(out.matches("(no_connect").count(), 2);
}

/// A malformed entry must not abort the rest — the useful failure mode when
/// flagging twenty pins is "nineteen landed and one is reported".
#[tokio::test]
async fn a_bad_entry_is_reported_without_losing_the_others() {
    let (out, body) =
        run(json!([{"x": 10.0, "y": 20.0}, {"x": "nope"}, {"x": 1.0, "y": 2.0}])).await;
    assert_eq!(body["added_count"], 2);
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
    assert_eq!(out.matches("(no_connect").count(), 2);
}

#[tokio::test]
async fn empty_list_is_a_no_op() {
    let (out, body) = run(json!([])).await;
    assert_eq!(body["added_count"], 0);
    assert_eq!(out.matches("(no_connect").count(), 0);
}
