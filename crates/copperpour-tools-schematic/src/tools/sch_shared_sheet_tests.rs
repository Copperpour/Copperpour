//! Writes to a sheet that two projects of one folder place (#2021), on the
//! KiCad-saved projects of `shared_sheet_kicad10`. Its README has the oracle.

use crate::mcp::error::extract_error_kind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::ServerConfig;
use copperpour_schematic_editor::Schematic;
use copperpour_tool_api::test_support::{
    core_fixture, ok_json, result_text, served_call, shared_sheet_project, without_kicad_profile,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const ALPHA: &str = "/61a5651a-97dc-487b-9a94-5fb0279442cd/349c3aae-8f66-4136-8b35-c6307522d014";
const BETA: &str = "/6f8be80c-73ad-46d3-b883-6374b1a311e6/5c02a327-0a25-4e3a-8f5e-150394cb995a";

/// A copy of the two projects, and their shared sheet, with a library table of
/// their own in place of the user's.
fn projects() -> (tempfile::TempDir, PathBuf) {
    without_kicad_profile();
    let directory = tempfile::tempdir().unwrap();
    let sheet = shared_sheet_project(directory.path());
    let rows: String = ["Device", "power"]
        .map(|name| {
            let library = core_fixture(format!("reference_prefix_kicad10/{name}.kicad_sym"));
            let uri = crate::tools::library::quote_lib_table_string(&library.to_string_lossy());
            format!(
                "(lib (name \"{name}\") (type \"KiCad\") (uri {uri}) (options \"\") (descr \"\"))"
            )
        })
        .concat();
    std::fs::write(
        directory.path().join("sym-lib-table"),
        format!("(sym_lib_table (version 7) {rows})"),
    )
    .unwrap();
    (directory, sheet)
}

async fn served(tool: &str, sheet: &Path, mut args: Value) -> CallToolResult {
    args["schematic"] = json!(sheet.to_str().unwrap());
    let handler = crate::test_handler(ServerConfig {
        auto_load_toolsets: true,
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    served_call(&handler, tool, args).await
}

/// The `(project, path, reference)` records of the symbol with `uuid`, sorted.
fn records(sheet: &Path, uuid: &Value) -> Vec<(String, String, String)> {
    let mut records: Vec<_> = Schematic::load(sheet)
        .unwrap()
        .symbols
        .iter()
        .find(|symbol| Some(symbol.uuid.as_str()) == uuid.as_str())
        .expect("the placed symbol")
        .instances()
        .into_iter()
        .map(|i| (i.project.unwrap(), i.path.unwrap(), i.reference.unwrap()))
        .collect();
    records.sort();
    records
}

fn in_both(alpha: &str, beta: &str) -> Vec<(String, String, String)> {
    vec![
        ("alpha".into(), ALPHA.into(), alpha.into()),
        ("beta".into(), BETA.into(), beta.into()),
    ]
}

fn shared_with_beta() -> Value {
    json!([{ "project": "beta", "instance_paths": [BETA] }])
}

fn resistor(reference: &str) -> Value {
    json!({ "lib_id": "Device:R", "reference": reference, "x": 152.4, "y": 76.2 })
}

#[tokio::test]
async fn a_placed_component_is_recorded_for_every_project() {
    let (_directory, sheet) = projects();
    let mut args = resistor("R3");
    args["verbose"] = json!(true);
    let placed = ok_json(&served("add_schematic_component", &sheet, args).await);
    assert_eq!(records(&sheet, &placed["uuid"]), in_both("R3", "R3"));
    assert_eq!(placed["project"], "alpha");
    assert_eq!(placed["instance_paths"], json!([ALPHA]));
    assert_eq!(placed["shared_with"], shared_with_beta());

    // The sheet it leaves takes the next write.
    let batch = json!({ "components": [{ "lib_id": "Device:R", "reference": "R4",
        "x": 177.8, "y": 76.2 }] });
    let batch = ok_json(&served("batch_place_components", &sheet, batch).await);
    assert_eq!(batch["placed_count"], 1, "{batch}");
    let placed = &batch["placed"][0];
    assert_eq!(records(&sheet, &placed["uuid"]), in_both("R4", "R4"));
    assert_eq!(placed["shared_with"], shared_with_beta());
}

/// Edits of a symbol both projects record, which a record of a project that
/// does not place the sheet still stops.
#[tokio::test]
async fn a_symbol_of_the_sheet_can_be_edited_moved_and_deleted() {
    let edits = [
        (
            "edit_schematic_component",
            json!({ "reference": "R1", "value": "22k", "new_reference": "R7" }),
        ),
        (
            "move_schematic_component",
            json!({ "reference": "R1", "x": 101.6, "y": 127.0 }),
        ),
        (
            "rotate_schematic_component",
            json!({ "reference": "R1", "rotation": 90 }),
        ),
        ("delete_schematic_component", json!({ "reference": "R1" })),
    ];
    for (tool, args) in edits {
        let (_directory, sheet) = projects();
        let saved = std::fs::read_to_string(&sheet).unwrap();
        // A delete takes the symbol's records along, whoever they name.
        if tool != "delete_schematic_component" {
            let foreign = saved.replace("(project \"beta\"", "(project \"gamma\"");
            std::fs::write(&sheet, &foreign).unwrap();
            let refused = served(tool, &sheet, args.clone()).await;
            assert_eq!(
                extract_error_kind(&refused).as_deref(),
                Some("ambiguous_target"),
                "{tool}"
            );
            assert_eq!(std::fs::read_to_string(&sheet).unwrap(), foreign, "{tool}");
        }

        std::fs::write(&sheet, &saved).unwrap();
        ok_json(&served(tool, &sheet, args).await);
        let after = Schematic::load(&sheet).unwrap().symbols.into_vec();
        let find = |reference: &str| after.iter().find(|s| s.reference() == Some(reference));
        match tool {
            "edit_schematic_component" => {
                let uuid = json!(find("R7").expect("the renamed symbol").uuid);
                assert_eq!(records(&sheet, &uuid), in_both("R7", "R7"));
            }
            "delete_schematic_component" => assert!(find("R1").is_none()),
            _ => {
                let uuid = json!(find("R1").expect("the symbol stays").uuid);
                assert_eq!(records(&sheet, &uuid), in_both("R1", "R1"));
            }
        }
    }
}

/// R5 is on alpha's root only, and R9 on beta's.
#[tokio::test]
async fn a_designator_either_project_holds_is_refused() {
    for held in ["R5", "R9"] {
        let rename = json!({ "reference": "R1", "new_reference": held });
        for (tool, args) in [
            ("add_schematic_component", resistor(held)),
            ("edit_schematic_component", rename),
        ] {
            let (_directory, sheet) = projects();
            let before = std::fs::read(&sheet).unwrap();
            let result = served(tool, &sheet, args).await;
            assert_eq!(
                extract_error_kind(&result).as_deref(),
                Some("invalid_argument"),
                "{tool} {held}: {}",
                result_text(&result)
            );
            assert_eq!(std::fs::read(&sheet).unwrap(), before);
        }
    }
}

/// Leave the sheet's symbols with alpha's records alone.
fn drop_beta_records(sheet: &Path) {
    let source = std::fs::read_to_string(sheet).unwrap();
    let command = copperpour_sexp::SchematicCommand::drop_symbol_instance_project(
        &source,
        "beta",
        "placed from alpha",
    )
    .unwrap()
    .unwrap();
    let (without_beta, _) = copperpour_sexp::prepare_command(sheet, &source, &command).unwrap();
    std::fs::write(sheet, without_beta).unwrap();
}

/// Without a record for beta, KiCad shows beta the designator the symbol has,
/// so a rename there and one on beta's own sheet both see it.
#[tokio::test]
async fn a_symbol_a_project_has_no_record_for_holds_its_designator_there() {
    for (file, reference, held) in [
        ("shared.kicad_sch", "R1", "R9"),
        ("beta.kicad_sch", "R9", "R1"),
    ] {
        let (directory, sheet) = projects();
        drop_beta_records(&sheet);
        let target = directory.path().join(file);
        let before = std::fs::read(&target).unwrap();
        let args = json!({ "reference": reference, "new_reference": held });
        let result = served("edit_schematic_component", &target, args).await;
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("invalid_argument"),
            "{file}: {}",
            result_text(&result)
        );
        assert_eq!(std::fs::read(&target).unwrap(), before);
    }
}

/// The shared R2 is R8 in beta, which leaves R8 free in alpha.
#[tokio::test]
async fn a_designator_only_the_other_project_gives_a_shared_symbol_is_free() {
    let (directory, sheet) = projects();
    let source = std::fs::read_to_string(&sheet).unwrap();
    let r2 = source.find("(property \"Reference\" \"R2\"").unwrap();
    let record = r2 + source[r2..].find("(project \"beta\"").unwrap();
    let numbered_apart = source[record..].replacen("\"R2\"", "\"R8\"", 1);

    // Beta holds it, also when the record still carries a name beta had before.
    let beta = directory.path().join("beta.kicad_sch");
    for (project, target, reference) in [
        ("beta", &beta, "R9"),
        ("old", &beta, "R9"),
        ("old", &sheet, "R1"),
    ] {
        let named = numbered_apart.replacen("\"beta\"", &format!("\"{project}\""), 1);
        std::fs::write(&sheet, source[..record].to_string() + &named).unwrap();
        let rename = json!({ "reference": reference, "new_reference": "R8" });
        let refused = served("edit_schematic_component", target, rename).await;
        assert_eq!(
            extract_error_kind(&refused).as_deref(),
            Some("invalid_argument"),
            "{project} {reference}: {}",
            result_text(&refused)
        );
    }
    let rename = json!({ "reference": "R5", "new_reference": "R8" });
    let alpha = directory.path().join("alpha.kicad_sch");
    ok_json(&served("edit_schematic_component", &alpha, rename).await);
}

/// Alpha places the shared sheet twice, with R2 as R8 in the second instance.
/// Beta, which has no records on it, shows R2 alone, so R8 is free there.
#[tokio::test]
async fn a_second_instance_of_another_project_leaves_its_designator_free() {
    let rename = json!({ "reference": "R9", "new_reference": "R8" });
    for (tool, args) in [
        ("edit_schematic_component", rename),
        ("add_schematic_component", resistor("R8")),
    ] {
        let (directory, sheet) = projects();
        drop_beta_records(&sheet);
        let source = std::fs::read_to_string(&sheet).unwrap();
        let r2 = source.find("(property \"Reference\" \"R2\"").unwrap();
        let start = r2 + source[r2..].find("\n\t\t\t\t(path ").unwrap();
        let end = start + source[start..].find("\n\t\t\t\t)").unwrap() + "\n\t\t\t\t)".len();
        let second = source[start..end]
            .replace(ALPHA, &format!("{ALPHA}2"))
            .replace("\"R2\"", "\"R8\"");
        assert!(second.contains("R8") && second.contains(&format!("{ALPHA}2")));
        std::fs::write(&sheet, source[..end].to_string() + &second + &source[end..]).unwrap();
        let beta = directory.path().join("beta.kicad_sch");
        ok_json(&served(tool, &beta, args).await);
    }
}

/// Alpha holds #PWR01 and #PWR02, and beta #PWR03 as well.
#[tokio::test]
async fn power_symbols_are_numbered_within_each_project() {
    let (_directory, sheet) = projects();
    let args = json!({ "power_net": "GND", "x": 152.4, "y": 101.6 });
    let placed = ok_json(&served("add_power_symbol", &sheet, args).await);
    assert_eq!(placed["reference"], "#PWR03");
    assert_eq!(
        records(&sheet, &placed["uuid"]),
        in_both("#PWR03", "#PWR04")
    );
    assert_eq!(placed["shared_with"], shared_with_beta());

    let args = json!({ "power_net": "GND",
        "pins": [{ "reference": "R2", "pin_number": "2" }] });
    ok_json(&served("batch_add_power_symbol", &sheet, args).await);
    let symbols = Schematic::load(&sheet).unwrap().symbols.into_vec();
    let placed = symbols
        .iter()
        .find(|symbol| symbol.reference() == Some("#PWR04"))
        .expect("the batch's symbol");
    // Beta's #PWR05: the first symbol took its #PWR04.
    assert_eq!(
        records(&sheet, &json!(placed.uuid)),
        in_both("#PWR04", "#PWR05")
    );
}

/// A symbol's `Reference` is the first project's number, which leaves that
/// number free in the others.
#[tokio::test]
async fn a_power_number_of_one_project_stays_free_in_the_other() {
    let (directory, sheet) = projects();
    let power = |x: f64| json!({ "power_net": "GND", "x": x, "y": 101.6 });
    let alpha = directory.path().join("alpha.kicad_sch");
    // Alpha holds #PWR01 to #PWR04, and beta #PWR01 to #PWR03.
    for x in [152.4, 165.1] {
        ok_json(&served("add_power_symbol", &alpha, power(x)).await);
    }
    for (x, numbers) in [
        (152.4, in_both("#PWR05", "#PWR04")),
        (165.1, in_both("#PWR06", "#PWR05")),
    ] {
        let placed = ok_json(&served("add_power_symbol", &sheet, power(x)).await);
        assert_eq!(records(&sheet, &placed["uuid"]), numbers);
    }
}

#[tokio::test]
async fn text_table_and_title_block_edits_apply_unless_a_project_is_open() {
    let edits = [
        (
            "add_schematic_text",
            json!({ "text": "Shared note", "x": 50.8, "y": 50.8 }),
        ),
        (
            "add_schematic_table",
            json!({ "x": 50.8, "y": 127.0, "column_widths": [25.4], "rows": [["${R1:VALUE}"]] }),
        ),
        ("set_schematic_title_block", json!({ "title": "Shared" })),
    ];
    for (tool, args) in edits {
        let (directory, sheet) = projects();
        let before = std::fs::read(&sheet).unwrap();
        for project in ["alpha", "beta"] {
            let lock = directory.path().join(format!("~{project}.kicad_sch.lck"));
            std::fs::write(&lock, r#"{"hostname":"h","username":"u"}"#).unwrap();
            let refused = served(tool, &sheet, args.clone()).await;
            assert!(refused.is_error, "{tool}, {project} open");
            assert!(
                result_text(&refused).contains(&format!("{project}.kicad_sch")),
                "{tool}: {}",
                result_text(&refused)
            );
            assert_eq!(std::fs::read(&sheet).unwrap(), before, "{tool}");
            std::fs::remove_file(lock).unwrap();
        }
        ok_json(&served(tool, &sheet, args).await);
        assert_ne!(std::fs::read(&sheet).unwrap(), before, "{tool}");
    }
}

/// KiCad records a symbol only for the project it was placed from, until the
/// other one is opened and saved. The repair adds the missing records.
#[tokio::test]
async fn a_repair_covers_every_project_that_places_the_sheet() {
    let (_directory, sheet) = projects();
    drop_beta_records(&sheet);

    let refused = served("add_schematic_component", &sheet, resistor("R3")).await;
    assert_eq!(
        extract_error_kind(&refused).as_deref(),
        Some("stale_target")
    );
    assert!(result_text(&refused).contains("'alpha' and 'beta'"));

    let plan = ok_json(&served("repair_instance_metadata", &sheet, json!({})).await);
    assert_eq!(plan["status"], "ready", "{plan}");
    assert_eq!(plan["project"], "alpha");
    assert_eq!(plan["shared_with"], shared_with_beta());
    assert_eq!(plan["drop"], json!([]));
    assert_eq!(plan["add"][0]["project"], "beta");
    let apply = json!({ "dry_run": false, "expected_plan_revision": plan["plan_revision"] });
    ok_json(&served("repair_instance_metadata", &sheet, apply).await);

    let args = resistor("R3");
    let placed = ok_json(&served("add_schematic_component", &sheet, args).await);
    assert_eq!(records(&sheet, &placed["uuid"]), in_both("R3", "R3"));
}

/// The first project alone could be repaired, but the second lists a sheet
/// whose paths its walk does not give, so nothing is written for either.
#[tokio::test]
async fn a_repair_is_refused_when_the_second_project_has_two_top_level_sheets() {
    let (directory, sheet) = projects();
    let before = std::fs::read(&sheet).unwrap();
    let project_file = directory.path().join("beta.kicad_pro");
    let mut settings: Value =
        serde_json::from_str(&std::fs::read_to_string(&project_file).unwrap()).unwrap();
    settings["schematic"]["top_level_sheets"] = json!([
        { "uuid": "00000000-0000-0000-0000-000000000000", "name": "beta",
          "filename": "beta.kicad_sch" },
        { "uuid": "11111111-1111-1111-1111-111111111111", "name": "second",
          "filename": "second.kicad_sch" }
    ]);
    std::fs::write(&project_file, settings.to_string()).unwrap();

    let refused = served("repair_instance_metadata", &sheet, json!({})).await;
    assert_eq!(
        extract_error_kind(&refused).as_deref(),
        Some("invalid_argument")
    );
    let message = result_text(&refused);
    assert!(
        message.contains("beta.kicad_pro lists the top-level sheets"),
        "{message}"
    );
    assert_eq!(std::fs::read(&sheet).unwrap(), before);
}

/// `project` picks whose records are numbered, and which other sheets hold
/// their numbers: R9 is on beta's root, so beta's next free one is R3.
#[tokio::test]
async fn annotation_reads_the_sheets_of_the_project_it_is_given() {
    let (_directory, sheet) = projects();
    let refused = served("annotate_schematic", &sheet, json!({ "dry_run": true })).await;
    assert_eq!(
        extract_error_kind(&refused).as_deref(),
        Some("invalid_argument")
    );
    for project in ["alpha", "beta"] {
        let args = json!({ "dry_run": true, "project": project });
        let plan = ok_json(&served("annotate_schematic", &sheet, args).await);
        assert_eq!(plan["project"], project);
        let consulted = plan["other_sheets_consulted"].as_array().unwrap();
        assert_eq!(consulted.len(), 1, "{plan}");
        let root = format!("{project}.kicad_sch");
        assert!(consulted[0].as_str().unwrap().ends_with(&root), "{plan}");
    }
}

/// Adding a sheet to the shared one would need a record per project, which
/// it does not write yet, so it stays refused and says why.
#[tokio::test]
async fn an_edit_within_one_project_names_every_owner() {
    let (_directory, sheet) = projects();
    let before = std::fs::read(&sheet).unwrap();
    let args = json!({ "sheet_name": "Sub", "sheet_file": "sub.kicad_sch",
        "x": 50.8, "y": 127.0 });
    let refused = served("add_hierarchical_sheet", &sheet, args).await;
    assert_eq!(extract_error_kind(&refused).as_deref(), Some("conflict"));
    let message = result_text(&refused);
    assert!(message.contains("More than one project"), "{message}");
    assert!(message.contains("alpha.kicad_sch") && message.contains("beta.kicad_sch"));
    assert_eq!(std::fs::read(&sheet).unwrap(), before);
}

/// Two projects own the sheet, and a third in the folder cannot be read: at
/// its root, then at a sheet below it. Only an edit that needs a single owner
/// is refused for having two.
#[tokio::test]
async fn an_unreadable_third_project_is_named_as_the_cause() {
    let (directory, sheet) = projects();
    let root = std::fs::read_to_string(directory.path().join("alpha.kicad_sch")).unwrap();
    let cut_short = root[..root.len() / 2].to_string();
    let child_missing = root.replace("\"shared.kicad_sch\"", "\"missing.kicad_sch\"");
    assert_ne!(child_missing, root);
    std::fs::copy(
        directory.path().join("alpha.kicad_pro"),
        directory.path().join("gamma.kicad_pro"),
    )
    .unwrap();
    let before = std::fs::read(&sheet).unwrap();

    for gamma in [cut_short, child_missing] {
        std::fs::write(directory.path().join("gamma.kicad_sch"), gamma).unwrap();
        for (tool, args) in [
            ("add_schematic_component", resistor("R3")),
            ("repair_instance_metadata", json!({})),
        ] {
            let refused = served(tool, &sheet, args).await;
            assert_eq!(extract_error_kind(&refused).as_deref(), Some("conflict"));
            let text = result_text(&refused);
            let cause = text.split("The sheet hierarchy of ").nth(1);
            let cause = cause.unwrap_or_else(|| panic!("{tool}: {text}"));
            assert!(cause.contains("gamma.kicad_pro"), "{tool}: {text}");
            assert!(!cause.contains("alpha.kicad_pro"), "{tool}: {text}");
            assert!(!text.contains("More than one project"), "{tool}: {text}");
        }

        let args = json!({ "sheet_name": "New", "sheet_file": "new.kicad_sch", "x": 200, "y": 50 });
        let refused = served("add_hierarchical_sheet", &sheet, args).await;
        assert_eq!(extract_error_kind(&refused).as_deref(), Some("conflict"));
        let text = result_text(&refused);
        assert!(text.contains("More than one project"), "{text}");
    }
    assert_eq!(std::fs::read(&sheet).unwrap(), before);
}

/// A project of the folder that does not place the sheet has no say in it.
#[tokio::test]
async fn an_unrelated_open_project_does_not_block_a_write() {
    let (directory, sheet) = projects();
    std::fs::copy(&sheet, directory.path().join("gamma.kicad_sch")).unwrap();
    std::fs::copy(
        directory.path().join("alpha.kicad_pro"),
        directory.path().join("gamma.kicad_pro"),
    )
    .unwrap();
    std::fs::write(
        directory.path().join("~gamma.kicad_sch.lck"),
        r#"{"hostname":"h","username":"u"}"#,
    )
    .unwrap();
    ok_json(&served("add_schematic_component", &sheet, resistor("R3")).await);
}

/// The projects number the symbol apart, so its records differ from its
/// displayed reference in one of them.
#[tokio::test]
async fn a_power_symbol_numbered_apart_is_seen_as_connected() {
    let (_directory, sheet) = projects();
    let args = json!({ "power_net": "GND", "x": 127.0, "y": 80.01 });
    ok_json(&served("add_power_symbol", &sheet, args).await);
    let before = std::fs::read(&sheet).unwrap();
    let args = json!({ "ref1": "R2", "pin1": "2", "ref2": "#PWR03", "pin2": "1" });
    let connected = ok_json(&served("connect_pins", &sheet, args).await);
    assert_eq!(connected["already_connected"], true, "{connected}");
    assert_eq!(std::fs::read(&sheet).unwrap(), before);
}

#[tokio::test]
async fn a_symbol_recorded_once_per_project_gives_its_field_style() {
    let (_directory, sheet) = projects();
    let args = json!({ "reference": "R1", "style_from": "R2" });
    ok_json(&served("edit_schematic_component", &sheet, args).await);
}

/// R1 is one symbol in both projects. R5 is alpha's alone, and #PWR01 is
/// another symbol in each: `kicad-cli sch export pdf` shows alpha's KIID as
/// unresolved in beta, and the typed reference as each project's own.
#[tokio::test]
async fn a_table_links_only_symbols_every_project_has() {
    let (_directory, sheet) = projects();
    let args = json!({ "x": 50.8, "y": 127.0, "column_widths": [25.4],
        "rows": [["${R1:VALUE}"], ["${R5:VALUE}"], ["${#PWR01:VALUE}"]] });
    let table = &ok_json(&served("add_schematic_table", &sheet, args).await)["table"];
    let r1 = &Schematic::load(&sheet).unwrap();
    let r1 = &r1.symbols.by_reference("R1").unwrap().uuid;
    assert_eq!(
        table["rows"],
        json!([
            [format!("${{{ALPHA}/{r1}:VALUE}}")],
            ["${R5:VALUE}"],
            ["${#PWR01:VALUE}"]
        ])
    );
    assert_eq!(table["display_rows"][0], json!(["${R1:VALUE}"]));
}

#[test]
fn a_unit_notation_holds_when_the_projects_agree() {
    use crate::tools::sch_project_text::agreed_unit_notation;
    use copperpour_sexp::text_bounds::UnitNotation;
    let (directory, sheet) = projects();
    let set = |project: &str, separator: u32| {
        let path = directory.path().join(format!("{project}.kicad_pro"));
        let mut settings: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        settings["schematic"]["subpart_id_separator"] = json!(separator);
        std::fs::write(path, settings.to_string()).unwrap();
    };
    set("alpha", 46);
    set("beta", 46);
    assert!(agreed_unit_notation(&sheet).is_some_and(|n| n != UnitNotation::default()));
    set("beta", 45);
    assert!(agreed_unit_notation(&sheet).is_none());
}
