use super::*;
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
use std::sync::Arc;

fn test_ctx() -> ToolContext {
    ToolContext::<crate::tools::Standalone>::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    )
}

#[tokio::test]
async fn batch_delete_uuid_is_tab_indentation_safe_and_deduplicated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch-delete.kicad_sch");
    let uuid = "11111111-1111-1111-1111-111111111111";
    std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(wire\n\t\t(pts (xy 0 0) (xy 10 0))\n\t\t(uuid \"{uuid}\")\n\t)\n\t(text \"keep me\" (at 5 5 0) (uuid \"text\"))\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();

    let result = handle_batch_delete(
        &json!({
            "schematic": path.display().to_string(),
            "uuids": [uuid, "root", uuid]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains(uuid));
    assert!(after.contains("(uuid \"root\")"));
    assert!(after.contains("keep me"));
    assert!(after.contains("(sheet_instances"));
    assert!(copperpour_sexp::parse_sexp(&after).is_ok());
}

#[tokio::test]
async fn batch_delete_uuid_removes_top_level_text_but_preserves_structure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch-delete-text.kicad_sch");
    let text_uuid = "22222222-2222-2222-2222-222222222222";
    std::fs::write(
            &path,
            format!(
                "(kicad_sch\n  (version 20260306)\n  (generator \"eeschema\")\n  (uuid \"root\")\n  (text \"obsolete caption\"\n    (at 5 5 0)\n    (effects (font (size 1.27 1.27)))\n    (uuid \"{text_uuid}\")\n  )\n  (sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();

    let result = handle_batch_delete(
        &json!({
            "schematic": path.display().to_string(),
            "uuids": [text_uuid]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains("obsolete caption"));
    assert!(after.contains("(uuid \"root\")"));
    assert!(after.contains("(sheet_instances"));
    assert!(copperpour_sexp::parse_sexp(&after).is_ok());
}
