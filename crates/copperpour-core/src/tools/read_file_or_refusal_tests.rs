//! Regression tests for [`super::read_file_or_refusal`] and
//! [`super::read_optional_file_or_refusal`] and their migrated callers (#1127).

use super::{
    ServerConfig, bound_parse_reason, classify_staged_optional_file_read,
    classify_staged_required_file_read, lock_directory_refusal, lock_directory_unavailable_in,
    read_file_or_refusal, read_optional_file_or_refusal, sexp_read_refusal_in_chain,
};
use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::CallToolResult;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const NON_UTF8_BYTES: &[u8] = &[0xff, 0xfe, 0x00, 0x28];

use copperpour_tool_api::test_support::result_json as parse_body;

fn sexp_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../copperpour-sexp/tests/fixtures")
        .join(name)
}

async fn make_handler() -> McpHandler {
    McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .unwrap()
}

async fn call_tool(handler: &McpHandler, name: &str, arguments: Value) -> CallToolResult {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1127,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    assert!(response.error.is_none(), "{name} RPC error: {response:?}");
    serde_json::from_value(response.result.expect("a result")).unwrap()
}

#[test]
fn read_file_or_refusal_classifies_ok_not_found_invalid_data_and_other_io() {
    let dir = tempfile::tempdir().unwrap();

    let valid = dir.path().join("valid.kicad_pcb");
    std::fs::write(&valid, "(kicad_pcb)\n").unwrap();
    let text = read_file_or_refusal(&valid, "Board file", "Cannot read board")
        .unwrap()
        .unwrap();
    assert_eq!(text, "(kicad_pcb)\n");

    let missing = dir.path().join("missing.kicad_pcb");
    let not_found = read_file_or_refusal(&missing, "Board file", "Cannot read board")
        .unwrap()
        .unwrap_err();
    assert!(not_found.is_error);
    let body = parse_body(&not_found);
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], missing.display().to_string());
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Board file not found"),
        "{body:?}"
    );

    let broken = dir.path().join("broken.kicad_pcb");
    std::fs::write(&broken, NON_UTF8_BYTES).unwrap();
    let malformed = read_file_or_refusal(&broken, "Board file", "Cannot read board")
        .unwrap()
        .unwrap_err();
    assert!(malformed.is_error);
    let body = parse_body(&malformed);
    assert_eq!(body["error"]["kind"], "malformed_file");
    assert_eq!(body["error"]["path"], broken.display().to_string());
    assert!(!body["error"]["reason"].as_str().unwrap().is_empty());
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Cannot read board"),
        "{body:?}"
    );

    // Reading a directory is not a denied file read, even on Windows.
    let err = read_file_or_refusal(dir.path(), "Board file", "Cannot read board")
        .expect_err("directory read should propagate as anyhow::Error");
    assert!(!err.to_string().is_empty());
}

#[test]
fn read_optional_file_or_refusal_returns_none_for_missing_and_malformed_for_invalid_data() {
    let dir = tempfile::tempdir().unwrap();

    let missing = dir.path().join("absent.kicad_dru");
    let absent = read_optional_file_or_refusal(&missing, "Cannot read custom rules file")
        .unwrap()
        .unwrap();
    assert_eq!(absent, None);

    let broken = dir.path().join("broken.kicad_dru");
    std::fs::write(&broken, NON_UTF8_BYTES).unwrap();
    let malformed = read_optional_file_or_refusal(&broken, "Cannot read custom rules file")
        .unwrap()
        .unwrap_err();
    assert!(malformed.is_error);
    let body = parse_body(&malformed);
    assert_eq!(body["error"]["kind"], "malformed_file");
    assert_eq!(body["error"]["path"], broken.display().to_string());
}

/// A `Lock`-stage `NotFound` (the lock directory could not be prepared)
/// must never be classified as the document being missing: for an
/// existing document that answered "file not found" about the document
/// itself (#1395, review finding on PR #1453). Only `Document`-stage
/// failures classify.
#[test]
fn staged_read_classifies_only_document_stage_failures() {
    use copperpour_sexp::{DocumentReadError, SexpError};

    let path = Path::new("/tmp/existing-board.kicad_pcb");
    let lock_not_found = || {
        DocumentReadError::Lock(SexpError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "lock state missing",
        )))
    };

    let propagated = classify_staged_required_file_read(
        Err(lock_not_found()),
        path,
        "Board file",
        "Cannot read board",
    )
    .expect_err("a lock-stage failure propagates instead of classifying");
    assert!(
        lock_directory_unavailable_in(&propagated).is_none(),
        "a bare lock I/O error is not a lock-directory failure: {propagated:?}"
    );

    let document_not_found = classify_staged_required_file_read(
        Err(DocumentReadError::Document(SexpError::Io(
            std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        ))),
        path,
        "Board file",
        "Cannot read board",
    )
    .unwrap()
    .unwrap_err();
    let body = parse_body(&document_not_found);
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], path.display().to_string());

    let lock_unavailable = classify_staged_optional_file_read(
        Err(DocumentReadError::Lock(
            SexpError::LockDirectoryUnavailable {
                lock_directory: PathBuf::from("/state/locks"),
                reason: "File exists (os error 17)".to_string(),
            },
        )),
        path,
        "Cannot read board",
    )
    .expect_err("a lock-stage failure propagates instead of reading as absent");
    let (lock_directory, reason) =
        lock_directory_unavailable_in(&lock_unavailable).expect("the variant survives the chain");
    assert_eq!(lock_directory, Path::new("/state/locks"));
    assert_eq!(reason, "File exists (os error 17)");

    let optional_lock =
        classify_staged_optional_file_read(Err(lock_not_found()), path, "Cannot read board");
    assert!(
        optional_lock.is_err(),
        "an optional read must not treat a lock failure as an absent file"
    );
}

/// The `conflict` refusal dispatch builds for a lock-directory failure
/// names the lock directory and the `COPPERPOUR_STATE_DIR` remedy, with
/// the lock directory as the conflicting path (#1395).
#[test]
fn lock_directory_refusal_names_the_lock_directory_and_state_dir() {
    let refusal = lock_directory_refusal(
        Path::new("/state/locks"),
        "File exists (os error 17)",
        "edit_footprint_pad",
    );
    assert!(refusal.is_error);
    let body = parse_body(&refusal);
    assert_eq!(body["error"]["kind"], "conflict");
    assert_eq!(body["error"]["paths"], json!(["/state/locks"]));
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("/state/locks"), "{message}");
    assert!(message.contains("COPPERPOUR_STATE_DIR"), "{message}");
    assert!(message.contains("edit_footprint_pad"), "{message}");
}

#[test]
fn sexp_read_refusal_in_chain_classifies_document_io_but_not_conflicts() {
    let path = Path::new("/tmp/test-board.kicad_pcb");

    let nf_err: anyhow::Error = copperpour_sexp::SexpError::Io(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "missing",
    ))
    .into();
    let nf = sexp_read_refusal_in_chain(&nf_err, path, "Board file", "Cannot read board")
        .expect("NotFound should map to file_not_found");
    let body = parse_body(&nf);
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], path.display().to_string());

    let bad_err: anyhow::Error = copperpour_sexp::SexpError::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "stream did not contain valid UTF-8",
    ))
    .into();
    let bad = sexp_read_refusal_in_chain(&bad_err, path, "Board file", "Cannot read board")
        .expect("InvalidData should map to malformed_file");
    let body = parse_body(&bad);
    assert_eq!(body["error"]["kind"], "malformed_file");
    assert_eq!(body["error"]["path"], path.display().to_string());

    let conflict: anyhow::Error = copperpour_sexp::SexpError::Conflict {
        path: path.to_path_buf(),
    }
    .into();
    assert!(
        sexp_read_refusal_in_chain(&conflict, path, "Board file", "Cannot read board").is_none()
    );

    let perm = anyhow::Error::new(copperpour_sexp::SexpError::Io(
        std::io::ErrorKind::PermissionDenied.into(),
    ))
    .context("reading board");
    let refusal =
        sexp_read_refusal_in_chain(&perm, path, "Board file", "Cannot read board").unwrap();
    let body = parse_body(&refusal);
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], path.display().to_string());
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("read permissions")
    );
}

#[test]
fn access_denied_is_not_an_absent_optional_file_or_a_lock_refusal() {
    use copperpour_sexp::{DocumentReadError, SexpError};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.kicad_dru");
    let denied = || SexpError::Io(std::io::ErrorKind::PermissionDenied.into());
    let classify = |error, path: &Path| {
        classify_staged_optional_file_read(Err(error), path, "Cannot read rules")
    };
    let refusal = classify(DocumentReadError::Document(denied()), &path)
        .unwrap()
        .unwrap_err();
    let body = parse_body(&refusal);
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], json!(path));
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("do not assume it is missing")
    );
    assert!(classify(DocumentReadError::Lock(denied()), &path).is_err());
    assert!(classify(DocumentReadError::Document(denied()), dir.path()).is_err());
}

#[test]
fn os_error_32_is_a_sharing_violation_only_on_windows() {
    use copperpour_sexp::SexpError;
    let dir = tempfile::tempdir().unwrap();
    let path = &dir.path().join("board.kicad_pcb");
    let error = || SexpError::Io(std::io::Error::from_raw_os_error(32));
    let chained =
        || sexp_read_refusal_in_chain(&error().into(), path, "Board file", "Cannot read board");
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _held = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        assert_eq!(
            std::fs::File::open(path).unwrap_err().raw_os_error(),
            Some(32)
        );
        let direct = read_optional_file_or_refusal(path, "Cannot read board")
            .unwrap()
            .unwrap_err();
        for refusal in [direct, chained().unwrap()] {
            let body = parse_body(&refusal);
            assert!(refusal.is_error);
            assert_eq!(body["error"]["kind"], "file_not_found");
            assert_eq!(body["error"]["path"], json!(path));
            let message = body["message"].as_str().unwrap();
            assert!(message.contains("Close the program"), "{body}");
        }
    }
    #[cfg(not(windows))]
    {
        let read = Err(copperpour_sexp::DocumentReadError::Document(error()));
        assert!(classify_staged_optional_file_read(read, path, "Cannot read board").is_err());
        assert!(chained().is_none());
    }
}

#[tokio::test]
async fn migrated_tools_refuse_non_utf8_files_as_malformed_file_via_served_dispatch() {
    let handler = make_handler().await;
    // Capture on, automatic sending off: each typed refusal below must stay
    // out of issue capture (#1452), not merely carry the right kind.
    #[cfg(feature = "issue-reporting")]
    let (_report_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
    #[cfg(feature = "issue-reporting")]
    let pending_before = reporter.list_pending();
    let dir = tempfile::tempdir().unwrap();

    let sym = dir.path().join("bad.kicad_sym");
    std::fs::write(&sym, NON_UTF8_BYTES).unwrap();
    let sym_s = sym.display().to_string();

    let fp = dir.path().join("bad.kicad_mod");
    std::fs::write(&fp, NON_UTF8_BYTES).unwrap();
    let fp_s = fp.display().to_string();

    let step_out = dir.path().join("out.step");
    let step_s = step_out.display().to_string();

    let sch = dir.path().join("bad.kicad_sch");
    std::fs::write(&sch, NON_UTF8_BYTES).unwrap();
    let sch_s = sch.display().to_string();

    let pcb = dir.path().join("bad.kicad_pcb");
    std::fs::write(&pcb, NON_UTF8_BYTES).unwrap();
    let pcb_s = pcb.display().to_string();

    // Project-local footprint library backed by a committed KiCad-saved fixture
    // so `place_component` resolves the footprint and reaches the board read
    // without depending on installed KiCad libraries.
    let local_pretty = dir.path().join("LocalLib1127.pretty");
    std::fs::create_dir_all(&local_pretty).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/socket_kicad10.kicad_mod"),
        local_pretty.join("R.kicad_mod"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("fp-lib-table"),
        "(fp_lib_table\n  (version 7)\n  (lib (name \"LocalLib1127\")(type \"KiCad\")(uri \"${KIPRJMOD}/LocalLib1127.pretty\")(options \"\")(descr \"\"))\n)\n",
    )
    .unwrap();

    // A project whose sym-lib-table holds non-UTF-8 bytes (#1452): the
    // register/unregister tools read the table optionally (an absent table
    // is created / an absent nickname), so only the classification of a
    // present-but-unreadable table is exercised.
    let proj_dir = dir.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let sym_table = proj_dir.join("sym-lib-table");
    std::fs::write(&sym_table, NON_UTF8_BYTES).unwrap();
    let sym_table_s = sym_table.display().to_string();
    let fp_table = proj_dir.join("fp-lib-table");
    std::fs::write(&fp_table, NON_UTF8_BYTES).unwrap();
    let fp_table_s = fp_table.display().to_string();
    let proj_s = proj_dir.join("board.kicad_pro").display().to_string();

    // A footprint library for rename_footprint (#1508): `Old` for the
    // ordinary rename, and `CASE` as left by a case-only rename from `case`
    // that stopped after renaming the file, which the next call finishes.
    let pretty = dir.path().join("Rename1508.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    let rename_old = pretty.join("Old.kicad_mod");
    std::fs::write(&rename_old, NON_UTF8_BYTES).unwrap();
    let rename_old_s = rename_old.display().to_string();
    let rename_case = pretty.join("CASE.kicad_mod");
    std::fs::write(&rename_case, NON_UTF8_BYTES).unwrap();
    let rename_case_s = rename_case.display().to_string();
    let pretty_s = pretty.display().to_string();

    // Valid KiCad fixture board with a non-UTF-8 sibling .kicad_dru file.
    let valid_pcb = dir.path().join("rules_board.kicad_pcb");
    std::fs::copy(sexp_fixture("ecc83-pp.kicad_pcb"), &valid_pcb).unwrap();
    let valid_pcb_s = valid_pcb.display().to_string();
    let dru = dir.path().join("rules_board.kicad_dru");
    std::fs::write(&dru, NON_UTF8_BYTES).unwrap();
    let dru_s = dru.display().to_string();

    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "set_symbol_properties",
            json!({ "library_path": sym_s, "symbol_name": "R", "value": "10k" }),
            &sym_s,
        ),
        (
            "set_symbol_graphics",
            json!({
                "library_path": sym_s,
                "symbol_name": "R",
                "revision": "rev-1",
                "unit": 1,
                "body_style": 1,
                "mode": "delete",
                "index": 0
            }),
            &sym_s,
        ),
        (
            "add_symbol_pin",
            json!({
                "library_path": sym_s,
                "symbol_name": "R",
                "number": "1",
                "name": "A",
                "type": "passive",
                "x": 0.0,
                "y": 0.0
            }),
            &sym_s,
        ),
        (
            "edit_symbol_pin",
            json!({
                "library_path": sym_s,
                "symbol_name": "R",
                "pin_number": "1",
                "name": "B"
            }),
            &sym_s,
        ),
        (
            "edit_symbol_pins",
            json!({
                "library_path": sym_s,
                "symbol_name": "R",
                "pins": [{ "pin_number": "1", "name": "B" }]
            }),
            &sym_s,
        ),
        (
            "delete_symbol_pin",
            json!({
                "library_path": sym_s,
                "symbol_name": "R",
                "pin_number": "1"
            }),
            &sym_s,
        ),
        (
            "rename_symbol",
            json!({
                "library_path": sym_s,
                "symbol_name": "R",
                "new_name": "R_NEW"
            }),
            &sym_s,
        ),
        (
            "delete_symbol",
            json!({ "library_path": sym_s, "symbol_name": "R" }),
            &sym_s,
        ),
        (
            "create_symbol",
            json!({
                "library_path": sym_s,
                "name": "NEW1452",
                "reference_prefix": "U",
                "pins": [{ "number": "1", "name": "A", "type": "passive", "x": 0, "y": 0 }]
            }),
            &sym_s,
        ),
        (
            "create_footprint",
            json!({
                "output": fp_s,
                "name": "NEW1452",
                "replace_existing": true,
                "pads": [{
                    "number": "1", "type": "thru_hole", "shape": "circle",
                    "x": 0.0, "y": 0.0, "width": 1.7, "height": 1.7, "drill": 1.0
                }]
            }),
            &fp_s,
        ),
        (
            "register_symbol_library",
            json!({
                "library_path": sym_s,
                "nickname": "Parts1452",
                "project": proj_s
            }),
            &sym_table_s,
        ),
        (
            "unregister_symbol_library",
            json!({ "nickname": "Parts1452", "project": proj_s }),
            &sym_table_s,
        ),
        (
            "register_footprint_library",
            json!({
                "library_path": dir.path().join("Parts1452.pretty").display().to_string(),
                "nickname": "Parts1452",
                "project": proj_s
            }),
            &fp_table_s,
        ),
        (
            "unregister_footprint_library",
            json!({ "nickname": "Parts1452", "project": proj_s }),
            &fp_table_s,
        ),
        (
            "set_footprint_graphics",
            json!({
                "footprint_path": fp_s,
                "selector": { "layer": "F.SilkS" },
                "mode": "delete"
            }),
            &fp_s,
        ),
        (
            "set_footprint_metadata",
            json!({
                "footprint_path": fp_s,
                "description": "Updated"
            }),
            &fp_s,
        ),
        (
            "set_footprint_models",
            json!({
                "footprint_path": fp_s,
                "mode": "delete"
            }),
            &fp_s,
        ),
        (
            "create_3d_model",
            json!({
                "output": step_s,
                "body": { "footprint_path": fp_s, "height_mm": 1.0 }
            }),
            &fp_s,
        ),
        (
            "rename_footprint",
            json!({ "library_path": pretty_s, "footprint_name": "Old", "new_name": "New" }),
            &rename_old_s,
        ),
        (
            "rename_footprint",
            json!({ "library_path": pretty_s, "footprint_name": "case", "new_name": "CASE" }),
            &rename_case_s,
        ),
        ("annotate_schematic", json!({ "schematic": sch_s }), &sch_s),
        (
            "score_placement",
            json!({ "board": pcb_s, "board_source": "saved" }),
            &pcb_s,
        ),
        (
            "get_placement_overview",
            json!({ "board": pcb_s, "board_source": "saved" }),
            &pcb_s,
        ),
        (
            "check_clearance",
            json!({ "board": pcb_s, "ref1": "R1", "ref2": "R2", "board_source": "saved" }),
            &pcb_s,
        ),
        (
            "set_custom_rule",
            json!({
                "board": valid_pcb_s,
                "name": "test_rule",
                "constraints": [{ "type": "clearance", "min": 0.2 }]
            }),
            &dru_s,
        ),
        (
            "delete_custom_rule",
            json!({ "board": valid_pcb_s, "name": "test_rule" }),
            &dru_s,
        ),
        ("list_custom_rules", json!({ "board": valid_pcb_s }), &dru_s),
        ("list_net_chains", json!({ "board": pcb_s }), &pcb_s),
        ("list_net_chains", json!({ "schematic": sch_s }), &sch_s),
        (
            "get_solder_mask_settings",
            json!({ "board": pcb_s }),
            &pcb_s,
        ),
        (
            "add_mounting_hole",
            json!({
                "board": pcb_s,
                "x": 10.0,
                "y": 10.0,
                "drill_diameter": 2.2,
                "reference": "H1"
            }),
            &pcb_s,
        ),
        (
            "move_component",
            json!({ "board": pcb_s, "reference": "R1", "x": 10.0, "y": 20.0 }),
            &pcb_s,
        ),
        (
            "rotate_component",
            json!({ "board": pcb_s, "reference": "R1", "rotation": 90.0 }),
            &pcb_s,
        ),
        (
            "set_component_placements",
            json!({
                "board": pcb_s,
                "placements": [{ "reference": "R1", "x": 10.0, "y": 20.0, "rotation": 0.0 }]
            }),
            &pcb_s,
        ),
        (
            "flip_component",
            json!({ "board": pcb_s, "reference": "R1", "layer": "B.Cu" }),
            &pcb_s,
        ),
        (
            "place_component",
            json!({
                "board": pcb_s,
                "footprint": "LocalLib1127:R",
                "reference": "R2",
                "x": 10.0,
                "y": 20.0
            }),
            &pcb_s,
        ),
        (
            "repeat_layout",
            json!({ "board": pcb_s, "anchor_reference": "R1" }),
            &pcb_s,
        ),
    ];

    for (name, args, expected_path) in cases {
        let result = call_tool(&handler, name, args).await;
        assert!(result.is_error, "{name} should refuse");
        let body = parse_body(&result);
        assert_eq!(
            body["error"]["kind"], "malformed_file",
            "{name} expected malformed_file, got {body}"
        );
        assert_eq!(
            body["error"]["path"], expected_path,
            "{name} reported wrong path: {body}"
        );
        assert!(
            !body["error"]["reason"]
                .as_str()
                .unwrap_or_default()
                .is_empty(),
            "{name} malformed_file must carry a reason: {body}"
        );
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, name);
    }

    // Refusals must leave every non-UTF-8 file untouched on disk.
    for path in [
        &sym,
        &fp,
        &sch,
        &pcb,
        &dru,
        &sym_table,
        &fp_table,
        &rename_old,
        &rename_case,
    ] {
        assert_eq!(std::fs::read(path).unwrap(), NON_UTF8_BYTES);
    }
    assert!(!step_out.exists());
    let mut renamed: Vec<_> = std::fs::read_dir(&pretty)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    renamed.sort();
    assert_eq!(
        renamed,
        ["CASE.kicad_mod", "Old.kicad_mod"],
        "nothing renamed"
    );
}

#[tokio::test]
async fn migrated_tools_preserve_not_found_behavior_via_served_dispatch() {
    let handler = make_handler().await;
    let dir = tempfile::tempdir().unwrap();

    let missing_sym = dir.path().join("missing.kicad_sym");
    let missing_fp = dir.path().join("missing.kicad_mod");
    let missing_sch = dir.path().join("missing.kicad_sch");
    let missing_pcb = dir.path().join("missing.kicad_pcb");
    let step_out = dir.path().join("out.step");

    let valid_pcb = dir.path().join("no_dru.kicad_pcb");
    std::fs::copy(sexp_fixture("ecc83-pp.kicad_pcb"), &valid_pcb).unwrap();
    let missing_dru = dir.path().join("no_dru.kicad_dru");

    let cases: Vec<(&str, Value, &Path)> = vec![
        (
            "rename_symbol",
            json!({
                "library_path": missing_sym.display().to_string(),
                "symbol_name": "R",
                "new_name": "R2"
            }),
            &missing_sym,
        ),
        (
            "create_3d_model",
            json!({
                "output": step_out.display().to_string(),
                "body": { "footprint_path": missing_fp.display().to_string(), "height_mm": 1.0 }
            }),
            &missing_fp,
        ),
        (
            "annotate_schematic",
            json!({ "schematic": missing_sch.display().to_string() }),
            &missing_sch,
        ),
        (
            "score_placement",
            json!({ "board": missing_pcb.display().to_string(), "board_source": "saved" }),
            &missing_pcb,
        ),
        (
            "delete_custom_rule",
            json!({ "board": valid_pcb.display().to_string(), "name": "r1" }),
            &missing_dru,
        ),
        (
            "list_net_chains",
            json!({ "board": missing_pcb.display().to_string() }),
            &missing_pcb,
        ),
        (
            "list_net_chains",
            json!({ "schematic": missing_sch.display().to_string() }),
            &missing_sch,
        ),
        (
            "add_mounting_hole",
            json!({
                "board": missing_pcb.display().to_string(),
                "x": 10.0,
                "y": 10.0,
                "drill_diameter": 2.2,
                "reference": "H1"
            }),
            &missing_pcb,
        ),
        (
            "move_component",
            json!({
                "board": missing_pcb.display().to_string(),
                "reference": "R1",
                "x": 10.0,
                "y": 20.0
            }),
            &missing_pcb,
        ),
    ];

    for (name, args, expected_path) in cases {
        let result = call_tool(&handler, name, args).await;
        assert!(result.is_error, "{name} should refuse");
        let body = parse_body(&result);
        assert_eq!(
            body["error"]["kind"], "file_not_found",
            "{name} expected file_not_found, got {body}"
        );
        assert_eq!(body["error"]["path"], expected_path.display().to_string());
    }

    // list_custom_rules treats an absent .kicad_dru as empty, not file_not_found.
    let list_result = call_tool(
        &handler,
        "list_custom_rules",
        json!({ "board": valid_pcb.display().to_string() }),
    )
    .await;
    assert!(!list_result.is_error, "{list_result:?}");
    let list_body = parse_body(&list_result);
    assert_eq!(list_body["exists"], false);
    assert_eq!(list_body["count"], 0);
}

fn assert_add_outcome(tool: &str, body: &Value) {
    if tool == "add_schematic_component" {
        assert_eq!(body["outcome"]["status"], "failed", "{tool}: {body}");
        assert_eq!(body["outcome"]["completed"], 0, "{tool}: {body}");
    }
}

/// An expected refusal stays out of issue capture: `before` is the pending
/// list snapshot from `isolated_issue_reporter` (capture on, automatic
/// sending off, empty store), so equality proves the refusal neither added
/// a report nor incremented an existing one's count (#1416).
#[cfg(feature = "issue-reporting")]
fn assert_refusal_not_captured(
    reporter: &std::sync::Arc<crate::issue_reporting::IssueReporter>,
    before: &[crate::issue_reporting::PendingReport],
    tool: &str,
) {
    assert_eq!(
        reporter.list_pending().as_slice(),
        before,
        "{tool}: an expected refusal must not add to or increment issue reports"
    );
}

fn sheet_reader_calls(path: &Path) -> Vec<(&'static str, Value)> {
    let sch = path.display().to_string();
    vec![
        (
            "add_schematic_component",
            json!({"schematic": sch, "lib_id": "Device:R", "x": 100.0, "y": 100.0}),
        ),
        (
            "batch_place_components",
            json!({"schematic": sch, "components": [{"lib_id": "Device:R", "x": 100.0, "y": 100.0}]}),
        ),
        (
            "add_power_symbol",
            json!({"schematic": sch, "power_net": "GND", "x": 100.0, "y": 100.0}),
        ),
        (
            "add_power_symbol",
            json!({"schematic": sch, "power_net": "GND", "reference": "R1", "pin_number": "1"}),
        ),
        (
            "batch_add_power_symbol",
            json!({"schematic": sch, "power_net": "GND", "pins": [{"reference": "R1", "pin_number": "1"}]}),
        ),
        ("list_schematic_components", json!({"schematic": sch})),
        (
            "delete_schematic_component",
            json!({"schematic": sch, "reference": "R1"}),
        ),
        (
            "edit_schematic_component",
            json!({"schematic": sch, "reference": "R1", "value": "10k"}),
        ),
        (
            "move_schematic_component",
            json!({"schematic": sch, "reference": "R1", "x": 100.0, "y": 100.0}),
        ),
        (
            "rotate_schematic_component",
            json!({"schematic": sch, "reference": "R1", "rotation": 90}),
        ),
        (
            "mirror_schematic_component",
            json!({"schematic": sch, "reference": "R1", "mirror": "x"}),
        ),
        (
            "move_connected",
            json!({"schematic": sch, "reference": "R1", "x": 100.0, "y": 100.0}),
        ),
        (
            "move_region",
            json!({"schematic": sch, "x1": 0.0, "y1": 0.0, "x2": 100.0, "y2": 100.0, "dx": 10.0, "dy": 0.0}),
        ),
        (
            "add_component_annotation",
            json!({"schematic": sch, "reference": "R1", "key": "Note", "value": "test"}),
        ),
        (
            "group_components",
            json!({"schematic": sch, "references": ["R1"], "group_name": "grp"}),
        ),
        (
            "replace_component",
            json!({"schematic": sch, "reference": "R1", "new_lib_id": "Device:C"}),
        ),
        ("update_symbols_from_library", json!({"schematic": sch})),
        ("reset_schematic_field_positions", json!({"schematic": sch})),
        (
            "get_schematic_component",
            json!({"schematic": sch, "reference": "R1"}),
        ),
        (
            "get_schematic_pin_locations",
            json!({"schematic": sch, "reference": "R1"}),
        ),
        (
            "batch_get_schematic_pin_locations",
            json!({"schematic": sch, "references": ["R1"]}),
        ),
        (
            "apply_template",
            json!({"schematic": sch, "template_id": "i2c_pullups"}),
        ),
    ]
}

/// #1416, #1419, #1454: the component tools and `apply_template` read the target
/// sheet through `load_schematic_or_refusal` / `load_schematic_tree_or_refusal`.
/// A missing sheet is `file_not_found`, a directory `invalid_argument`, and a
/// non-UTF-8, truncated, empty or non-`kicad_sch` sheet `malformed_file`.
/// Damaged sheets are derived from the committed KiCad-saved pin-contact
/// fixture and `ecc83-pp.kicad_pcb`.
/// An isolated issue reporter (capture on, automatic sending off) proves
/// each refusal stays out of issue capture, so none is a new report or an
/// increment of an existing one.
#[tokio::test]
async fn component_tools_refuse_unreadable_sheets_by_kind_via_served_dispatch() {
    let handler = make_handler().await;
    #[cfg(feature = "issue-reporting")]
    let (_report_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
    #[cfg(feature = "issue-reporting")]
    let pending_before = reporter.list_pending();
    let dir = tempfile::tempdir().unwrap();
    let fixture_bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pin_contact_kicad10/pin_contact.kicad_sch"),
    )
    .unwrap();

    let missing = dir.path().join("missing.kicad_sch");

    let non_utf8 = dir.path().join("non_utf8.kicad_sch");
    let mut bad_utf8 = Vec::with_capacity(fixture_bytes.len() + 2);
    bad_utf8.extend_from_slice(&fixture_bytes[..120]);
    bad_utf8.extend_from_slice(&[0xff, 0xfe]);
    bad_utf8.extend_from_slice(&fixture_bytes[120..]);
    std::fs::write(&non_utf8, &bad_utf8).unwrap();

    let truncated = dir.path().join("truncated.kicad_sch");
    std::fs::write(&truncated, &fixture_bytes[..200]).unwrap();

    let wrong_root = dir.path().join("board.kicad_sch");
    let board_bytes = std::fs::read(sexp_fixture("ecc83-pp.kicad_pcb")).unwrap();
    std::fs::write(&wrong_root, &board_bytes).unwrap();

    for (tool, args) in sheet_reader_calls(&missing) {
        let result = call_tool(&handler, tool, args).await;
        assert!(result.is_error, "{tool} should refuse");
        let body = parse_body(&result);
        assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
        assert_eq!(
            body["error"]["path"],
            missing.display().to_string(),
            "{tool}: {body}"
        );
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.contains("Schematic not found"), "{tool}: {body}");
        assert_add_outcome(tool, &body);
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, tool);
    }
    assert!(!missing.exists());

    for (tool, args) in sheet_reader_calls(&non_utf8) {
        let result = call_tool(&handler, tool, args).await;
        assert!(result.is_error, "{tool} should refuse");
        let body = parse_body(&result);
        assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
        assert_eq!(
            body["error"]["path"],
            non_utf8.display().to_string(),
            "{tool}: {body}"
        );
        let reason = body["error"]["reason"].as_str().unwrap_or_default();
        assert!(reason.contains("UTF-8"), "{tool}: {body}");
        assert_add_outcome(tool, &body);
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, tool);
    }
    assert_eq!(std::fs::read(&non_utf8).unwrap(), bad_utf8);

    for (tool, args) in sheet_reader_calls(&truncated) {
        let result = call_tool(&handler, tool, args).await;
        assert!(result.is_error, "{tool} should refuse");
        let body = parse_body(&result);
        assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
        assert_eq!(
            body["error"]["path"],
            truncated.display().to_string(),
            "{tool}: {body}"
        );
        let reason = body["error"]["reason"].as_str().unwrap_or_default();
        assert!(
            reason.contains("offset 200"),
            "{tool}: expected the real parse failure, got {reason:?}"
        );
        assert_add_outcome(tool, &body);
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, tool);
    }
    assert_eq!(
        std::fs::read(&truncated).unwrap(),
        fixture_bytes[..200].to_vec()
    );

    // A board file named as a schematic must refuse, never be rewritten as
    // an empty sheet with a component placed on it.
    for (tool, args) in sheet_reader_calls(&wrong_root) {
        let result = call_tool(&handler, tool, args).await;
        assert!(result.is_error, "{tool} should refuse");
        let body = parse_body(&result);
        assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
        assert_eq!(
            body["error"]["path"],
            wrong_root.display().to_string(),
            "{tool}: {body}"
        );
        let reason = body["error"]["reason"].as_str().unwrap_or_default();
        assert!(
            reason.contains("expected a (kicad_sch ...) document"),
            "{tool}: {body}"
        );
        assert_add_outcome(tool, &body);
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, tool);
    }
    assert_eq!(std::fs::read(&wrong_root).unwrap(), board_bytes);

    let empty = dir.path().join("empty.kicad_sch");
    std::fs::write(&empty, "").unwrap();
    for (tool, args) in sheet_reader_calls(&empty) {
        let result = call_tool(&handler, tool, args).await;
        assert!(result.is_error, "{tool} should refuse");
        let body = parse_body(&result);
        assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
        assert_eq!(
            body["error"]["path"],
            empty.display().to_string(),
            "{tool}: {body}"
        );
        let reason = body["error"]["reason"].as_str().unwrap_or_default();
        assert!(reason.contains("Cannot parse schematic"), "{tool}: {body}");
        assert_add_outcome(tool, &body);
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, tool);
    }
    assert_eq!(std::fs::read(&empty).unwrap(), b"");

    for (tool, args) in sheet_reader_calls(dir.path()) {
        let result = call_tool(&handler, tool, args).await;
        assert!(result.is_error, "{tool} should refuse");
        let body = parse_body(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
        assert_eq!(body["error"]["field"], "schematic", "{tool}: {body}");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(&dir.path().display().to_string()),
            "{tool}: expected the directory path in the message: {body}"
        );
        assert_add_outcome(tool, &body);
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, tool);
    }

    // `rotate_schematic_component` with `autoplace_fields: true` uses the preview
    // source reader so revision checks still precede decoding, while refusing
    // missing, directory, and damaged sheets with the same typed kinds (#1454).
    let rotate_autoplace = |path: &Path| {
        json!({
            "schematic": path.display().to_string(),
            "reference": "R1",
            "rotation": 90,
            "autoplace_fields": true
        })
    };
    let res = call_tool(
        &handler,
        "rotate_schematic_component",
        rotate_autoplace(&missing),
    )
    .await;
    assert!(res.is_error);
    let body = parse_body(&res);
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(
        body["error"]["path"],
        missing.display().to_string(),
        "{body}"
    );

    let res = call_tool(
        &handler,
        "rotate_schematic_component",
        rotate_autoplace(dir.path()),
    )
    .await;
    assert!(res.is_error);
    let body = parse_body(&res);
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "schematic", "{body}");

    for damaged in [&non_utf8, &truncated, &wrong_root, &empty] {
        let before_bytes = std::fs::read(damaged).unwrap();
        let res = call_tool(
            &handler,
            "rotate_schematic_component",
            rotate_autoplace(damaged),
        )
        .await;
        assert!(res.is_error, "{damaged:?}");
        let body = parse_body(&res);
        assert_eq!(
            body["error"]["kind"], "malformed_file",
            "{damaged:?}: {body}"
        );
        assert_eq!(
            body["error"]["path"],
            damaged.display().to_string(),
            "{body}"
        );
        assert_eq!(std::fs::read(damaged).unwrap(), before_bytes);
        #[cfg(feature = "issue-reporting")]
        assert_refusal_not_captured(&reporter, &pending_before, "rotate_schematic_component");
    }
}

/// A lock-stage failure must propagate out of the shared loader, never
/// be classified as a missing sheet: dispatch types the unpreparable
/// lock directory as a `conflict` naming it (#1395), with no issue
/// report captured. An unusable lock state root fails `create_dir_all`
/// with ENOENT before the document is read, deterministically on Linux
/// under `/proc`; a child process carries the env override so the
/// parallel suite never sees it. The test covers a placer, two read-only
/// tools, and a batch mutation, which share the one loader.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn schematic_lock_failure_propagates_instead_of_file_not_found() {
    const CHILD: &str = "COPPERPOUR_TEST_SHEET_LOCK_FAILURE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::read_file_or_refusal_tests::schematic_lock_failure_propagates_instead_of_file_not_found",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("COPPERPOUR_STATE_DIR", "/proc/copperpour-no-such-state-dir")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("test subprocess timed out")
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let handler = make_handler().await;
    #[cfg(feature = "issue-reporting")]
    let (_report_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
    let dir = tempfile::tempdir().unwrap();
    let fixture_bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pin_contact_kicad10/pin_contact.kicad_sch"),
    )
    .unwrap();
    let sheet = dir.path().join("sheet.kicad_sch");
    std::fs::write(&sheet, &fixture_bytes).unwrap();
    let sch = sheet.display().to_string();

    for (tool, args) in [
        (
            "add_schematic_component",
            json!({"schematic": sch, "lib_id": "Device:R", "x": 100.0, "y": 100.0}),
        ),
        ("list_schematic_wires", json!({"schematic": sch})),
        ("list_schematic_components", json!({"schematic": sch})),
        (
            "batch_connect_to_net",
            json!({
                "schematic": sch,
                "net": "N",
                "pins": [{"reference": "U1", "pin_number": "1"}]
            }),
        ),
        (
            "delete_schematic_component",
            json!({"schematic": sch, "reference": "U1"}),
        ),
        (
            "edit_schematic_component",
            json!({"schematic": sch, "reference": "U1", "value": "10k"}),
        ),
        (
            "move_schematic_component",
            json!({"schematic": sch, "reference": "U1", "x": 100.0, "y": 100.0}),
        ),
        (
            "get_schematic_component",
            json!({"schematic": sch, "reference": "U1"}),
        ),
        (
            "replace_component",
            json!({"schematic": sch, "reference": "U1", "new_lib_id": "Device:C"}),
        ),
        (
            "apply_template",
            json!({"schematic": sch, "template_id": "i2c_pullups"}),
        ),
    ] {
        let result = call_tool(&handler, tool, args).await;
        assert!(result.is_error, "{tool} should fail");
        let body = parse_body(&result);
        assert_eq!(
            body["error"]["kind"], "conflict",
            "{tool}: a lock-stage failure must propagate, not refuse as a \
             missing sheet: {body}"
        );
        assert_eq!(
            body["error"]["paths"],
            json!(["/proc/copperpour-no-such-state-dir/locks"]),
            "{tool}: {body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("COPPERPOUR_STATE_DIR"),
            "{tool}: {body}"
        );
    }
    #[cfg(feature = "issue-reporting")]
    assert!(
        reporter.list_pending().is_empty(),
        "the typed lock-directory refusal is expected, so nothing is captured: {:?}",
        reporter.list_pending()
    );
    assert_eq!(std::fs::read(&sheet).unwrap(), fixture_bytes);
}

#[test]
fn schematic_parse_reason_is_bounded_at_200_chars() {
    let exact = "a".repeat(200);
    assert_eq!(bound_parse_reason(&exact), exact);

    let long = "b".repeat(260);
    let bounded = bound_parse_reason(&long);
    assert_eq!(bounded.chars().count(), 203);
    assert!(bounded.ends_with("..."), "{bounded}");
}
