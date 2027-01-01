//! Moves between two sheets that both projects of `shared_sheet_kicad10` place (#2087).

use super::*;
use copperpour_tool_api::test_support::shared_sheet_project;

const ALPHA: &str = "61a5651a-97dc-487b-9a94-5fb0279442cd";
const BETA: &str = "6f8be80c-73ad-46d3-b883-6374b1a311e6";
const IN_ALPHA: &str = "349c3aae-8f66-4136-8b35-c6307522d014";
const IN_BETA: &str = "5c02a327-0a25-4e3a-8f5e-150394cb995a";
const SUB: &str = "0b6f2f0e-54f4-4a0c-9d0b-3a1c8e7d2f61";
const R1: &str = "f34ff52a-e49d-4cdd-b6f2-b53f68b54675";
const R2: &str = "72ea29e6-53f1-4133-b994-63c864f87fdb";
const POWER: &str = "219fbd6c-29f9-4b7e-afee-05d191761188";

/// The shared sheet with an empty child, where beta numbers `reference` as `renumbered`.
fn fixture(reference: &str, renumbered: &str) -> (tempfile::TempDir, Request) {
    let dir = tempfile::tempdir().unwrap();
    let shared = shared_sheet_project(dir.path());
    let mut sheet = std::fs::read_to_string(&shared).unwrap();
    let record = |reference: &str| {
        format!("(path \"/{BETA}/{IN_BETA}\"\n\t\t\t\t\t(reference \"{reference}\")")
    };
    assert_eq!(sheet.matches(&record(reference)).count(), 1);
    sheet = sheet.replace(&record(reference), &record(renumbered));
    sheet.insert_str(
        sheet.rfind(')').unwrap(),
        &format!(
            "\t(sheet\n\t\t(at 200 100)\n\t\t(size 30 20)\n\t\t(uuid \"{SUB}\")\n\
             \t\t(property \"Sheetname\" \"Sub\"\n\t\t\t(at 200 99 0)\n\t\t)\n\
             \t\t(property \"Sheetfile\" \"sub.kicad_sch\"\n\t\t\t(at 200 121 0)\n\t\t)\n\t)\n"
        ),
    );
    std::fs::write(&shared, sheet).unwrap();
    std::fs::write(
        dir.path().join("sub.kicad_sch"),
        "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\
         \t(uuid \"7c1f7d1e-2f0b-4f8a-8a39-5f3b1f0c9a42\")\n\t(paper \"A4\")\n\t(lib_symbols)\n)\n",
    )
    .unwrap();
    let request = Request {
        schematic: dir.path().join("alpha.kicad_sch"),
        source_sheet_instance: format!("/{ALPHA}/{IN_ALPHA}"),
        destination_sheet_instance: format!("/{ALPHA}/{IN_ALPHA}/{SUB}"),
        object_uuids: vec![R2.into()],
        offset_x_mm: 0.0,
        offset_y_mm: 0.0,
        dry_run: true,
        expected_plan_revision: None,
    };
    (dir, request)
}

fn arguments(request: &Request) -> Value {
    json!({
        "schematic": request.schematic,
        "source_sheet_instance": request.source_sheet_instance,
        "destination_sheet_instance": request.destination_sheet_instance,
        "object_uuids": request.object_uuids,
        "offset_x_mm": request.offset_x_mm,
        "offset_y_mm": request.offset_y_mm,
    })
}

/// A project folder and the arguments of a move alpha and beta share.
pub(in crate::tools) fn shared_move() -> (tempfile::TempDir, Value) {
    let (dir, request) = fixture("R2", "R20");
    (dir, arguments(&request))
}

/// A board for beta whose one footprint is the part R2.
fn add_beta_board(dir: &Path) {
    let board =
        include_str!("../../../../copperpour-core/tests/fixtures/drc_ownership_j1.kicad_pcb");
    let board = board.replace(
        "/dc16e7b1-abe3-4faa-bfec-023e07549c11",
        &format!("/{IN_BETA}/{R2}"),
    );
    std::fs::write(dir.join("beta.kicad_pcb"), board).unwrap();
}

/// Every file under `dir` except KiCad's locks, with its content.
fn saved_files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(saved_files(&path));
        } else if path.extension().is_none_or(|extension| extension != "lck") {
            files.insert(path.clone(), std::fs::read(path).unwrap());
        }
    }
    files
}

#[test]
fn a_move_updates_the_records_and_board_of_each_project() {
    let (dir, request) = fixture("R2", "R20");
    add_beta_board(dir.path());
    let plans = Plan::prepare_transfer(&request, None).unwrap();
    let projects: Vec<_> = plans.iter().map(|plan| plan.project.as_str()).collect();
    assert_eq!(projects, ["alpha", "beta"]);
    let alone = reply(&plans[..1], "planned", "id");
    assert!(alone.get("shared_with").is_none(), "{alone}");
    let moved = ErcIdentityIndex::build(&plans[1], true).unwrap();
    assert!(
        moved
            .pins
            .iter()
            .any(|pin| pin.reference == "R20" && !pin.repeated)
    );
    assert_eq!(
        plans[1].netlist_identities.keys().collect::<Vec<_>>(),
        ["R20"]
    );

    let lock = dir.path().join("beta.kicad_pro");
    let lock = copperpour_sexp::writer::kicad_project_lock_path(&lock).unwrap();
    let commit = || copperpour_sexp::commit_file_transaction(dir.path(), Plan::transitions(&plans));
    std::fs::write(&lock, "test-owned editor lock").unwrap();
    assert!(commit().is_err(), "beta was opened before the write");
    std::fs::remove_file(lock).unwrap();
    commit().unwrap();
    let sub =
        copperpour_schematic_editor::Schematic::load(dir.path().join("sub.kicad_sch")).unwrap();
    let records: Vec<_> = sub.symbols[0]
        .instances()
        .into_iter()
        .map(|record| (record.path.unwrap(), record.reference.unwrap()))
        .collect();
    let expected = [
        (format!("/{ALPHA}/{IN_ALPHA}/{SUB}"), "R2".to_owned()),
        (format!("/{BETA}/{IN_BETA}/{SUB}"), "R20".to_owned()),
    ];
    assert_eq!(records, expected);
    let board = std::fs::read_to_string(dir.path().join("beta.kicad_pcb")).unwrap();
    assert!(board.contains(&format!("(path \"/{IN_BETA}/{SUB}/{R2}\")")));
    std::fs::write(
        dir.path().join("beta.kicad_pcb"),
        "saved by another program",
    )
    .unwrap();
    let report = report_committed_transfer(&plans, "", "id", OPERATION);
    let text = copperpour_tool_api::test_support::result_text(&report);
    assert!(text.contains("mutation_outcome_uncertain"), "{text}");
}

#[test]
fn references_are_read_by_path_as_kicad_reads_them() {
    let (dir, request) = fixture("R2", "R20");
    // KiCad names no project in some records.
    let root = dir.path().join("alpha.kicad_sch");
    let saved = std::fs::read_to_string(&root).unwrap();
    std::fs::write(&root, saved.replace("(project \"alpha\"", "(project \"\"")).unwrap();
    let mut plans = Plan::prepare_transfer(&request, None).unwrap();
    let pins = ErcIdentityIndex::build(&plans[0], false).unwrap().pins;
    assert!(pins.iter().any(|pin| pin.reference == "R5"));
    assert!(pins.iter().all(|pin| !pin.repeated));
    let unrecorded = parse_sexp("(symbol (property \"Reference\" \"R7\"))").unwrap();
    assert_eq!(plans[0].references(&unrecorded), ["R7"]);
    let root = plans[0].root.clone();
    // A second record, at another sheet's path, leaves the reference open.
    let document = plans[0].documents.get_mut(&root).unwrap();
    let saved = document.before.clone();
    let record = format!("(path \"/{ALPHA}\"\n\t\t\t\t\t(reference \"R5\")");
    let stale = format!("(path \"/{ALPHA}/{IN_ALPHA}\" (reference \"R6\"))\n{record}");
    assert_eq!(saved.matches(&record).count(), 1);
    document.before = saved.replace(&record, &stale);
    let pins = ErcIdentityIndex::build(&plans[0], false).unwrap().pins;
    assert!(pins.iter().any(|pin| pin.reference == "R5" && pin.repeated));
    plans[0].documents.get_mut(&root).unwrap().before = saved;
    // One record does not tell two placements of a sheet apart.
    plans[0].instances.insert("/again".into(), root);
    let index = ErcIdentityIndex::build(&plans[0], false).unwrap();
    let again = |pin: &ErcPinIdentity| pin.reference == "R5" && pin.repeated;
    assert!(index.pins.iter().any(again));
    assert!(!index.repeated.is_empty());
    // A project copied as files has the same UUIDs. KiCad 10.0.9 lists R20 for both.
    for file in ["beta.kicad_sch", "beta.kicad_pro", "shared.kicad_sch"] {
        let path = dir.path().join(file);
        let copied = std::fs::read_to_string(&path).unwrap();
        let copied = copied.replace(BETA, ALPHA).replace(IN_BETA, IN_ALPHA);
        std::fs::write(path, copied).unwrap();
    }
    let plans = Plan::prepare_transfer(&request, None).unwrap();
    let references: Vec<_> = plans
        .iter()
        .map(|plan| plan.references[R2].as_str())
        .collect();
    assert_eq!(references, ["R20", "R20"]);
}

#[test]
fn a_split_expects_the_references_of_each_project() {
    let (_dir, mut request) = fixture("R1", "R10");
    request.object_uuids = vec![R1.into(), POWER.into()];
    let mut args = arguments(&request);
    args["boundary"] = json!({"cut_wire_uuids": [], "keep_global_names": ["GND"], "ports": []});
    let boundary = split::Boundary::from_args(&args).unwrap();
    let plans = Plan::prepare_transfer(&request, Some(&boundary)).unwrap();
    let pins: Vec<_> = plans
        .iter()
        .map(|plan| &plan.split_global_pins[0].1)
        .collect();
    assert!(pins[0].contains(&("R1".into(), "2".into())), "{pins:?}");
    assert!(pins[1].contains(&("R10".into(), "2".into())), "{pins:?}");
}

#[test]
fn a_move_that_is_wrong_for_either_project_is_refused() {
    let refusal =
        |request: &Request| format!("{:#}", Plan::prepare_transfer(request, None).err().unwrap());
    // R9 is on beta's own root sheet.
    let (_dir, request) = fixture("R2", "R9");
    assert!(refusal(&request).contains("All units of a moved reference"));
    // The same with both moved parts saved as R1, one from each project.
    let (dir, mut request) = fixture("R2", "R9");
    request.object_uuids.push(R1.into());
    let shared = dir.path().join("shared.kicad_sch");
    let mut sheet = std::fs::read_to_string(&shared).unwrap();
    let record = |reference: &str| {
        format!("(path \"/{ALPHA}/{IN_ALPHA}\"\n\t\t\t\t\t(reference \"{reference}\")")
    };
    for (from, to) in [
        (record("R1"), record("R3")),
        (record("R2"), record("R1")),
        ("\"Reference\" \"R2\"".into(), "\"Reference\" \"R1\"".into()),
    ] {
        assert_eq!(sheet.matches(&from).count(), 1);
        sheet = sheet.replace(&from, &to);
    }
    std::fs::write(shared, sheet).unwrap();
    assert!(refusal(&request).contains("All units of a moved reference"));
    let (_dir, request) = fixture("R2", "R?");
    assert!(refusal(&request).contains("in project 'beta' before transfer"));

    let (dir, mut request) = fixture("R2", "R2");
    let beta = dir.path().join("beta.kicad_sch");
    let mut second = std::fs::read_to_string(&beta).unwrap();
    second.insert_str(
        second.rfind(')').unwrap(),
        "\t(sheet\n\t\t(uuid \"3d0a5a4e-6a3b-4f0e-b5de-1f1f5b7a0c11\")\n\t\t(property \"Sheetname\" \"Again\")\n\
         \t\t(property \"Sheetfile\" \"sub.kicad_sch\")\n\t)\n",
    );
    let saved = std::fs::read_to_string(&beta).unwrap();
    std::fs::write(&beta, second).unwrap();
    let text = refusal(&request);
    assert!(
        text.contains("Project 'beta' places both sheets too"),
        "{text}"
    );
    assert!(text.contains("repeated instances"), "{text}");

    std::fs::write(&beta, saved).unwrap();
    request.source_sheet_instance = format!("/{ALPHA}");
    request.destination_sheet_instance = format!("/{ALPHA}/{IN_ALPHA}");
    assert!(refusal(&request).contains("Only one of the two sheets is placed by beta"));
}

#[tokio::test]
async fn sheets_shared_with_a_project_in_another_folder_are_refused() {
    let (dir, request) = fixture("R2", "R20");
    let below = dir.path().join("below");
    std::fs::create_dir(&below).unwrap();
    for file in [
        "beta.kicad_pro",
        "beta.kicad_sch",
        "shared.kicad_sch",
        "sub.kicad_sch",
    ] {
        std::fs::rename(dir.path().join(file), below.join(file)).unwrap();
    }
    let alpha = std::fs::read_to_string(&request.schematic).unwrap();
    let placed = "\"shared.kicad_sch\"";
    assert_eq!(alpha.matches(placed).count(), 1);
    let alpha = alpha.replace(placed, "\"below/shared.kicad_sch\"");
    std::fs::write(&request.schematic, alpha).unwrap();
    let before = saved_files(dir.path());
    let handler = crate::test_handler(super::super::ServerConfig {
        ipc_address: String::new(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let result =
        copperpour_tool_api::test_support::served_call(&handler, OPERATION, arguments(&request))
            .await;
    let text = copperpour_tool_api::test_support::result_text(&result);
    let refused: Value = serde_json::from_str(text).unwrap();
    assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("Cannot prove project ownership")
            && message.contains("MultipleOwners")
            && message.contains("beta.kicad_sch"),
        "{message}"
    );
    assert_eq!(saved_files(dir.path()), before);
}

/// This mock checks that both projects are asked for, not KiCad's semantics.
#[cfg(unix)]
#[tokio::test]
async fn both_projects_are_checked_before_one_write() {
    let (dir, request) = fixture("R2", "R20");
    let control = tempfile::tempdir().unwrap();
    let export = |project: &str, root: &str, sheet: &str, reference: &str| {
        let sheets = [
            ("/".to_owned(), format!("{project}.kicad_sch")),
            (format!("/{sheet}/"), "shared.kicad_sch".to_owned()),
            (format!("/{sheet}/{SUB}/"), "sub.kicad_sch".to_owned()),
        ];
        let listed: String = sheets
            .iter()
            .map(|(path, file)| {
                format!("<sheet tstamps=\"{path}\"><title_block><source>{file}</source></title_block></sheet>")
            })
            .collect();
        let netlist = format!(
            "<export><design>{listed}</design><components><comp ref=\"{reference}\"><tstamps>{R2}</tstamps>\
             <sheetpath names=\"/Shared/Sub/\" tstamps=\"/{sheet}/{SUB}/\"/><property name=\"Sheetfile\" value=\"sub.kicad_sch\"/></comp></components>\
             <nets><net name=\"N\" class=\"Default\"><node ref=\"{reference}\" pin=\"1\"/></net></nets></export>"
        );
        std::fs::write(control.path().join(format!("{project}.net")), netlist).unwrap();
        let for_board = format!(
            "(export (components (comp (ref \"{reference}\") (sheetpath (tstamps \"/{sheet}/{SUB}/\")) (tstamps \"{R2}\"))) \
             (nets (net (name \"N\") (node (ref \"{reference}\") (pin \"1\")))))"
        );
        std::fs::write(control.path().join(format!("{project}.pcb")), for_board).unwrap();
        let sheets: Vec<_> = sheets
            .iter()
            .map(|(path, _)| {
                let path = format!("/{root}{path}");
                json!({"uuid_path": path.trim_end_matches('/'), "violations": []})
            })
            .collect();
        std::fs::write(
            control.path().join(format!("{project}.erc")),
            json!({"kicad_version": "10.0.9", "sheets": sheets}).to_string(),
        )
        .unwrap();
    };
    export("alpha", ALPHA, IN_ALPHA, "R2");
    export("beta", BETA, IN_BETA, "R20");
    let script = cli::test_support::write_script(
        control.path(),
        "fake-kicad-cli",
        "#!/bin/sh\nfor root; do :; done\nhere=$(dirname \"$0\")\nname=$(basename \"$root\" .kicad_sch)\n\
         if [ -f \"$here/late\" ]; then touch \"$(cat \"$here/late\")\"; fi\n\
         if [ \"$2\" = erc ]; then cp \"$here/$name.erc\" \"$4\"\n\
         elif [ \"$7\" = kicadsexpr ]; then cp \"$here/$name.pcb\" \"$5\"; else cp \"$here/$name.net\" \"$5\"; fi\n",
        "",
    );
    let handler = crate::test_handler(super::super::ServerConfig {
        kicad_cli: script.to_str().unwrap().to_owned(),
        ipc_address: String::new(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let call = async |args: &Value| {
        let result =
            copperpour_tool_api::test_support::served_call(&handler, OPERATION, args.clone()).await;
        let text = copperpour_tool_api::test_support::result_text(&result);
        serde_json::from_str::<Value>(text).unwrap()
    };
    let mut args = arguments(&request);

    let lock = copperpour_sexp::writer::kicad_project_lock_path(&dir.path().join("beta.kicad_pro"));
    let lock = lock.unwrap();
    std::fs::write(&lock, "test-owned editor lock").unwrap();
    assert_eq!(call(&args).await["error"]["kind"], "unsafe_file_fallback");
    std::fs::remove_file(lock).unwrap();

    export("beta", BETA, IN_BETA, "R2");
    let refused = call(&args).await;
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("Project 'beta': KiCad candidate verification failed"),
        "{message}"
    );
    export("beta", BETA, IN_BETA, "R20");

    let planned = call(&args).await;
    let beta = &planned["shared_with"][0];
    assert_eq!(beta["project"], "beta", "{planned}");
    assert_eq!(
        beta["path_mapping"][format!("/{BETA}/{IN_BETA}/{R2}")],
        format!("/{BETA}/{IN_BETA}/{SUB}/{R2}")
    );
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = planned["plan_revision"].clone();
    let project = dir.path().join("beta.kicad_pro");
    let saved = std::fs::read_to_string(&project).unwrap();
    std::fs::write(&project, format!("{saved}\n")).unwrap();
    assert_eq!(call(&args).await["error"]["kind"], "stale_target");
    std::fs::write(&project, saved).unwrap();
    let late = dir.path().join("beta.kicad_pcb");
    std::fs::write(control.path().join("late"), late.to_str().unwrap()).unwrap();
    let refused = call(&args).await;
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("PCB appeared"),
        "{refused}"
    );
    std::fs::remove_file(control.path().join("late")).unwrap();
    std::fs::remove_file(&late).unwrap();

    add_beta_board(dir.path());
    let before = saved_files(dir.path());
    let mut with_board = arguments(&request);
    let planned = call(&with_board).await;
    assert_eq!(planned["status"], "planned", "{planned}");
    let lock = copperpour_sexp::writer::kicad_editor_lock_path(&late).unwrap();
    let board_is_open = |refused: &Value| {
        assert_eq!(
            refused["error"]["kind"], "unsafe_file_fallback",
            "{refused}"
        );
        let message = refused["message"].as_str().unwrap();
        assert!(message.contains("~beta.kicad_pcb.lck"), "{message}");
        assert_eq!(saved_files(dir.path()), before);
    };
    std::fs::write(&lock, "test-owned editor lock").unwrap();
    board_is_open(&call(&with_board).await);
    std::fs::remove_file(&lock).unwrap();
    // Opened while KiCad checks the plan.
    with_board["dry_run"] = json!(false);
    with_board["expected_plan_revision"] = planned["plan_revision"].clone();
    std::fs::write(control.path().join("late"), lock.to_str().unwrap()).unwrap();
    board_is_open(&call(&with_board).await);
    std::fs::remove_file(control.path().join("late")).unwrap();
    std::fs::remove_file(lock).unwrap();

    let rules = dir.path().join("beta.kicad_dru");
    std::fs::write(
        &rules,
        "(version 1)\n(rule \"r\" (condition \"A.memberOfSheet('/Shared/')\") (constraint clearance (min 0.2mm)))\n",
    )
    .unwrap();
    let before = saved_files(dir.path());
    let refused = call(&arguments(&request)).await;
    assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("Project 'beta': Cannot relink PCB footprints")
            && message.contains("beta.kicad_dru"),
        "{message}"
    );
    assert_eq!(saved_files(dir.path()), before);
    std::fs::remove_file(rules).unwrap();
    std::fs::remove_file(late).unwrap();

    let applied = call(&args).await;
    assert_eq!(applied["status"], "moved", "{applied}");
    assert_eq!(applied["affected_files"].as_array().unwrap().len(), 2);
    let sub = std::fs::read_to_string(dir.path().join("sub.kicad_sch")).unwrap();
    assert!(sub.contains(&format!("/{BETA}/{IN_BETA}/{SUB}")));
}
