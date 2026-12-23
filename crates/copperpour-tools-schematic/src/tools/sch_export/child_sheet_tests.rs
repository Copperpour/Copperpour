//! Exports of a child sheet through a kicad-cli that takes only a root (#1759).

use crate::tools::ServerConfig;
use copperpour_tool_api::test_support::{
    RecordingCaptureSink, kicad_11_calls, kicad_11_cli, nested_pages_project, result_json,
    served_call,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Call `tool` on `schematic`. No call here may be captured for a bug report.
async fn export(tool: &str, cli: &Path, schematic: &Path, mut args: Value) -> (bool, Value) {
    let handler = crate::test_handler(ServerConfig {
        kicad_cli: cli.display().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let captured = RecordingCaptureSink::install(&handler);
    args["schematic"] = json!(schematic);
    let result = served_call(&handler, tool, args).await;
    assert!(captured.captured().is_empty(), "{result:?}");
    (result.is_error, result_json(&result))
}

fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let project = nested_pages_project(directory.path());
    let cli = kicad_11_cli(directory.path());
    (directory, project, cli)
}

#[tokio::test]
async fn a_child_sheet_svg_has_the_names_kicad_10_gives_it() {
    let (_directory, project, cli) = project();
    let output = project.join("out/bank.svg");
    let (is_error, body) = export(
        "export_schematic_svg",
        &cli,
        &project.join("bank.kicad_sch"),
        json!({ "output": output }),
    )
    .await;
    assert!(!is_error, "{body}");
    for (name, page) in [("bank", 2), ("bank-east", 3), ("bank-west", 4)] {
        let svg = std::fs::read_to_string(project.join(format!("out/{name}.svg"))).unwrap();
        assert!(svg.contains(&format!("page {page}<")), "{name}: {svg}");
    }
    assert_eq!(body["exported"], json!(output));
    assert_eq!(body["files"].as_array().unwrap().len(), 3, "{body}");
    assert_eq!(
        body["plotted_from_root"],
        json!({
            "root": project.join("nested_pages.kicad_sch"),
            "page": "2",
            "other_pages": ["10"],
        })
    );
}

#[tokio::test]
async fn a_child_sheet_pdf_has_its_pages_or_its_own_alone() {
    for (all_sheets, pages) in [(true, "pages 2,3,4\n"), (false, "pages 2\n")] {
        let (_directory, project, cli) = project();
        let output = project.join("bank.pdf");
        let (is_error, body) = export(
            "export_schematic_pdf",
            &cli,
            &project.join("bank.kicad_sch"),
            json!({ "output": output, "all_sheets": all_sheets }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(std::fs::read_to_string(output).unwrap(), pages);
        assert_eq!(body["plotted_from_root"]["page"], "2", "{body}");
    }
}

#[tokio::test]
async fn single_image_tools_say_which_placement_they_show() {
    let (_directory, project, cli) = project();
    for (tool, args) in [
        ("render_schematic_png", json!({ "width_px": 64 })),
        ("get_schematic_view", json!({})),
        ("set_visual_baseline", json!({ "width_px": 64 })),
        ("compare_visual_baseline", json!({})),
    ] {
        let (is_error, body) = export(tool, &cli, &project.join("bank.kicad_sch"), args).await;
        assert!(!is_error, "{tool}: {body}");
        assert_eq!(body["plotted_from_root"]["page"], "2", "{tool}: {body}");
    }
}

/// The root's netlist is the whole project's, so it is not written as the sheet's.
#[tokio::test]
async fn a_child_sheet_netlist_is_refused_naming_the_root() {
    let (_directory, project, cli) = project();
    let output = project.join("bank.net");
    let (is_error, body) = export(
        "generate_netlist",
        &cli,
        &project.join("bank.kicad_sch"),
        json!({ "output": output }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "schematic", "{body}");
    let root = project.join("nested_pages.kicad_sch");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains(&format!("rooted at '{}'", root.display())),
        "{body}"
    );
    assert!(!output.exists());
    assert_eq!(kicad_11_calls(&cli), ["bank.kicad_sch all"]);
}

/// From the root, KiCad plots a sheet it cannot load as a blank page.
#[tokio::test]
async fn a_child_sheet_kicad_cannot_load_is_not_plotted_from_the_root() {
    let (_directory, project, cli) = project();
    let bank = project.join("bank.kicad_sch");
    let saved = std::fs::read_to_string(&bank).unwrap();
    std::fs::write(&bank, saved.replacen("(uuid ", "(unloadable) (uuid ", 1)).unwrap();
    let output = project.join("bank.pdf");
    let (is_error, body) = export(
        "export_schematic_pdf",
        &cli,
        &bank,
        json!({ "output": output }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(!output.exists());
    assert_eq!(kicad_11_calls(&cli), ["bank.kicad_sch all"]);
}

#[tokio::test]
async fn a_sheet_without_a_usable_root_is_refused() {
    // No project places it.
    let (_directory, project, cli) = project();
    std::fs::remove_file(project.join("nested_pages.kicad_pro")).unwrap();
    let bank = project.join("bank.kicad_sch");
    let output = project.join("bank.pdf");
    let args = json!({ "output": output });
    let (_, body) = export("export_schematic_pdf", &cli, &bank, args.clone()).await;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.contains("No project beside or above"), "{body}");

    // Its project has another top-level sheet, whose pages count too.
    let root = project.join("nested_pages.kicad_sch");
    std::fs::write(
        project.join("nested_pages.kicad_pro"),
        json!({ "schematic": { "top_level_sheets": [
            { "filename": "nested_pages.kicad_sch", "name": "a", "uuid": "" },
            { "filename": "second.kicad_sch", "name": "b", "uuid": "" },
        ]}})
        .to_string(),
    )
    .unwrap();
    std::fs::copy(
        copperpour_tool_api::test_support::core_fixture(
            "top_level_sheets_kicad10/second.kicad_sch",
        ),
        project.join("second.kicad_sch"),
    )
    .unwrap();
    let (_, body) = export("export_schematic_pdf", &cli, &bank, args).await;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains(&format!("Pass '{}' instead", root.display())),
        "{body}"
    );
    assert!(!output.exists());
}
