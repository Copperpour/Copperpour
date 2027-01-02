//! `list_net_chains`: read KiCad 11 net chains from a saved `.kicad_sch` or `.kicad_pcb`.

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    BoardAccess, ToolContext, ToolDef, board_source, invalid_arg, malformed_file_refusal,
    opt_string, read_file_or_refusal, resolve_schematic_owners_in_any_folder,
    same_schematic_document,
};
use copperpour_sexp::net_chains::{
    document_format_version, parse_board_net_chains, parse_schematic_net_chains,
};
use copperpour_sexp::parse_sexp;
use serde_json::{Value, json};
use std::path::Path;

const READ_FAILED: &str = "Cannot read net chains from";
const MAX_ERROR_CHARS: usize = 200;

pub(super) fn tool() -> ToolDef {
    tool!(
        "list_net_chains",
        "List KiCad 11 net chains from a saved schematic (.kicad_sch) or board (.kicad_pcb). \
         Pass exactly one of `schematic` or `board`. Schematics store chain names, optional \
         from/to terminal pins, net class, color, and member nets (KiCad writes schematic \
         chains only in the project's first top-level sheet; when a chainless sheet is not \
         proven to be that sheet via .kicad_pro, the response includes a `note` naming it \
         when known). Boards store chain names, member nets (with legacy numeric \
         codes resolved against the board net table), and up to two terminal pads resolved to \
         footprint reference and pad number when present. Excludes unsaved editor changes and \
         reports `sources` and `source_evidence` for boards. Returns an empty list for KiCad \
         10 files or files with no chains. Changes nothing.",
        json!({
            "type": "object",
            "properties": {
                "schematic": {
                    "type": "string",
                    "description": "Path to a saved .kicad_sch file (KiCad writes schematic net chains only in the project's first top-level sheet). Pass schematic or board, not both"
                },
                "board": {
                    "type": "string",
                    "description": "Path to a saved .kicad_pcb file. Pass schematic or board, not both"
                }
            },
            "required": []
        }),
        |args, ctx| async move { handle_list_net_chains(args, ctx).await }
    )
    .with_board_access(BoardAccess::SavedSnapshot)
}

fn bounded_reason(reason: String) -> String {
    if reason.chars().count() <= MAX_ERROR_CHARS {
        return reason;
    }
    let mut out: String = reason.chars().take(MAX_ERROR_CHARS - 3).collect();
    out.push_str("...");
    out
}

fn chainless_sheet_note(path: &Path) -> Option<String> {
    match resolve_schematic_owners_in_any_folder(path) {
        Ok(owners) if !owners.is_empty() => {
            let mut other_firsts: Vec<std::path::PathBuf> = Vec::new();
            for owner in owners {
                let Some(first) = owner.top_level_sheets.first() else {
                    continue;
                };
                if !same_schematic_document(&first.schematic, path)
                    && !other_firsts
                        .iter()
                        .any(|seen| same_schematic_document(seen, &first.schematic))
                {
                    other_firsts.push(first.schematic.clone());
                }
            }
            if other_firsts.is_empty() {
                return None;
            }
            other_firsts.sort();
            if other_firsts.len() == 1 {
                Some(format!(
                    "No net_chain blocks in this sheet; KiCad writes schematic net chains only in \
                     the project's first top-level sheet ('{}').",
                    other_firsts[0].display()
                ))
            } else {
                let names = other_firsts
                    .iter()
                    .map(|p| format!("'{}'", p.display()))
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(format!(
                    "No net_chain blocks in this sheet; KiCad writes schematic net chains only in \
                     each owning project's first top-level sheet ({names})."
                ))
            }
        }
        Ok(_) => Some(
            "No net_chain blocks in this sheet, and no owning .kicad_pro was found to confirm it \
             is the project's first top-level sheet; KiCad writes schematic net chains only in the \
             project's first top-level sheet."
                .to_string(),
        ),
        Err(_) => Some(
            "No net_chain blocks in this sheet, and project ownership could not be confirmed from \
             sibling or ancestor .kicad_pro files; KiCad writes schematic net chains only in the \
             project's first top-level sheet."
                .to_string(),
        ),
    }
}

async fn handle_list_net_chains(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let schematic = match opt_string(args, "schematic") {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };
    let board = match opt_string(args, "board") {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };

    let (field, raw, label, is_board) = match (schematic, board) {
        (Some(path), None) => ("schematic", path, "Schematic file", false),
        (None, Some(path)) => ("board", path, "Board file", true),
        (None, None) => {
            return Ok(invalid_arg(
                "schematic",
                "provide either 'schematic' or 'board'",
            ));
        }
        (Some(_), Some(_)) => {
            return Ok(invalid_arg(
                "schematic",
                "provide either 'schematic' or 'board', not both",
            ));
        }
    };

    let expected_ext = if is_board { ".kicad_pcb" } else { ".kicad_sch" };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(invalid_arg(
            field,
            format!("expected a {expected_ext} file path"),
        ));
    }
    let path = Path::new(trimmed);
    if path.metadata().is_ok_and(|m| !m.is_file()) {
        return Ok(invalid_arg(
            field,
            format!("expected a {expected_ext} file path"),
        ));
    }

    let text = match read_file_or_refusal(path, label, READ_FAILED)? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let tree = match parse_sexp(&text) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(malformed_file_refusal(
                path,
                READ_FAILED,
                bounded_reason(format!("malformed_sexp: {error}")),
            ));
        }
    };
    let format_version = document_format_version(&tree);

    if is_board {
        let chains = match parse_board_net_chains(&tree) {
            Ok(chains) => chains,
            Err(error) => {
                return Ok(malformed_file_refusal(
                    path,
                    READ_FAILED,
                    bounded_reason(error.to_string()),
                ));
            }
        };
        let mut body = json!({
            "file": path.display().to_string(),
            "document_type": "board",
            "format_version": format_version,
            "count": chains.len(),
            "net_chains": chains,
        });
        board_source::provenance(
            &mut body,
            json!({ "net_chains": board_source::FROM_SAVED_BOARD }),
            board_source::saved_snapshot_evidence(ctx, path),
        );
        Ok(CallToolResult::json(&body))
    } else {
        let chains = match parse_schematic_net_chains(&tree) {
            Ok(chains) => chains,
            Err(error) => {
                return Ok(malformed_file_refusal(
                    path,
                    READ_FAILED,
                    bounded_reason(error.to_string()),
                ));
            }
        };
        let mut body = json!({
            "file": path.display().to_string(),
            "document_type": "schematic",
            "format_version": format_version,
            "count": chains.len(),
            "net_chains": chains,
            "source": "saved_schematic",
        });
        if chains.is_empty()
            && let Some(note) = chainless_sheet_note(path)
        {
            body["note"] = json!(note);
        }
        Ok(CallToolResult::json(&body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ServerConfig;
    use std::path::PathBuf;

    const SCH_FIXTURE: &str =
        include_str!("../../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_sch");
    const PCB_FIXTURE: &str =
        include_str!("../../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_pcb");
    const U2_PAD6_UUID: &str = "c9bb5df4-3ab2-47a0-9b01-2d14add991d0";
    const U1_PAD6_UUID: &str = "5c2795a5-0060-4bb1-98ff-3da6cb6a114a";

    fn fixture_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures")
            .join(name)
    }

    async fn call_served(name: &str, arguments: Value) -> (bool, Value) {
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let is_error = response["isError"].as_bool().unwrap_or(false);
        let body: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        (is_error, body)
    }

    #[tokio::test]
    async fn lists_kicad11_schematic_net_chains_via_served_dispatch() {
        let path = fixture_path("net_chains_kicad11.kicad_sch");
        let (is_error, body) = call_served("list_net_chains", json!({ "schematic": path })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["document_type"], "schematic");
        assert_eq!(body["format_version"], 20260722);
        assert_eq!(body["source"], "saved_schematic");
        assert_eq!(body["count"], 2);
        assert!(body.get("note").is_none(), "{body:#}");
        assert_eq!(
            body["net_chains"],
            json!([
                {
                    "name": "CHAIN_1",
                    "from": { "reference": "U2", "pin": "6" },
                    "to": { "reference": "U1", "pin": "6" },
                    "net_class": "CHAIN_NC_1",
                    "color": null,
                    "nets": ["Net-(R1-Pad1)", "Net-(R1-Pad2)", "Net-(R2-Pad2)"]
                },
                {
                    "name": "CHAIN_2",
                    "from": { "reference": "U3", "pin": "6" },
                    "to": { "reference": "U4", "pin": "6" },
                    "net_class": "CHAIN_NC_2",
                    "color": null,
                    "nets": ["Net-(R3-Pad1)", "Net-(R3-Pad2)", "Net-(R4-Pad2)"]
                }
            ])
        );
    }

    #[tokio::test]
    async fn lists_kicad11_board_net_chains_with_provenance_and_lock_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("net_chains_kicad11.kicad_pcb");
        std::fs::write(&board, PCB_FIXTURE).unwrap();

        let (is_error, body) = call_served("list_net_chains", json!({ "board": board })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["document_type"], "board");
        assert_eq!(body["format_version"], 20261031);
        assert_eq!(body["sources"]["net_chains"], "saved_board");
        assert_eq!(body["source_evidence"]["board_state"], "saved_board");
        assert_eq!(
            body["source_evidence"]["excludes_unsaved_editor_state"],
            true
        );
        assert_eq!(body["source_evidence"]["reason"], "saved_snapshot_only");
        assert_eq!(body["count"], 2);
        assert_eq!(
            body["net_chains"],
            json!([
                {
                    "name": "CHAIN_1",
                    "nets": ["Net-(R1-Pad1)", "Net-(R1-Pad2)", "Net-(R2-Pad2)"],
                    "terminal_pads": []
                },
                {
                    "name": "CHAIN_2",
                    "nets": ["Net-(R3-Pad1)", "Net-(R3-Pad2)", "Net-(R4-Pad2)"],
                    "terminal_pads": []
                }
            ])
        );

        let lock = dir.path().join("~net_chains_kicad11.kicad_pcb.lck");
        std::fs::write(&lock, "user host").unwrap();
        let (is_error, locked_body) =
            call_served("list_net_chains", json!({ "board": board })).await;
        assert!(!is_error, "{locked_body:#}");
        assert_eq!(
            locked_body["source_evidence"]["reason"],
            "saved_snapshot_only_with_editor_lock"
        );
    }

    #[test]
    fn bounded_reason_truncates_long_errors_safely() {
        let short = "short error".to_string();
        assert_eq!(bounded_reason(short.clone()), short);

        let long = "é".repeat(250);
        let truncated = bounded_reason(long);
        assert_eq!(truncated.chars().count(), MAX_ERROR_CHARS);
        assert!(truncated.ends_with("..."));
    }

    #[tokio::test]
    async fn lists_schematic_color_and_resolved_board_terminal_pads() {
        let dir = tempfile::tempdir().unwrap();

        let sch = dir.path().join("color.kicad_sch");
        let sch_text = SCH_FIXTURE.replacen(
            "(net_class \"CHAIN_NC_1\")",
            "(net_class \"CHAIN_NC_1\")\n\t\t(color 255 0 128 0.5)",
            1,
        );
        std::fs::write(&sch, sch_text).unwrap();
        let (is_error, sch_body) =
            call_served("list_net_chains", json!({ "schematic": sch })).await;
        assert!(!is_error, "{sch_body:#}");
        assert_eq!(
            sch_body["net_chains"][0]["color"],
            json!({ "r": 255, "g": 0, "b": 128, "a": 0.5 })
        );

        let pcb = dir.path().join("pads.kicad_pcb");
        let pcb_text = PCB_FIXTURE
            .replacen(
                "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t)",
                &format!(
                    "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t\t(terminal_pad \"{U2_PAD6_UUID}\")\n\t\t\t(terminal_pad \"{U1_PAD6_UUID}\")\n\t\t)"
                ),
                1,
            )
            .replacen(
                "\t\t\t\t(net \"Net-(R4-Pad2)\")\n\t\t\t)\n\t\t)",
                "\t\t\t\t(net \"Net-(R4-Pad2)\")\n\t\t\t)\n\t\t\t(terminal_pad \"00000000-0000-0000-0000-000000000000\")\n\t\t)",
                1,
            );
        std::fs::write(&pcb, pcb_text).unwrap();
        let (is_error, pcb_body) = call_served("list_net_chains", json!({ "board": pcb })).await;
        assert!(!is_error, "{pcb_body:#}");
        assert_eq!(
            pcb_body["net_chains"][0]["terminal_pads"],
            json!([
                { "uuid": U2_PAD6_UUID, "reference": "U2", "pad": "6" },
                { "uuid": U1_PAD6_UUID, "reference": "U1", "pad": "6" }
            ])
        );
        assert_eq!(
            pcb_body["net_chains"][1]["terminal_pads"],
            json!([
                { "uuid": "00000000-0000-0000-0000-000000000000", "reference": null, "pad": null }
            ])
        );
    }

    #[tokio::test]
    async fn kicad10_files_return_empty_list_and_unproven_or_secondary_sheets_add_note() {
        let k10_pcb = fixture_path("specctra_two_resistors.kicad_pcb");
        let (is_error, body) = call_served("list_net_chains", json!({ "board": k10_pcb })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["count"], 0);
        assert_eq!(body["net_chains"], json!([]));

        // Multi-top-level-sheet project where second.kicad_sch carries `(path "/")`,
        // matching KiCad QA `issue25198`'s `toplevel2.kicad_sch`.
        let multi_dir = tempfile::tempdir().unwrap();
        let toplevel = multi_dir.path().join("toplevel.kicad_sch");
        let child = multi_dir.path().join("child.kicad_sch");
        let second = multi_dir.path().join("second.kicad_sch");
        std::fs::copy(
            fixture_path("top_level_sheets_kicad10/toplevel.kicad_sch"),
            &toplevel,
        )
        .unwrap();
        std::fs::copy(
            fixture_path("top_level_sheets_kicad10/child.kicad_sch"),
            &child,
        )
        .unwrap();
        std::fs::copy(fixture_path("ecc83_multiunit.kicad_sch"), &second).unwrap();
        std::fs::write(
            multi_dir.path().join("toplevel.kicad_pro"),
            json!({
                "schematic": {
                    "top_level_sheets": [
                        {
                            "filename": "toplevel.kicad_sch",
                            "name": "Root",
                            "uuid": "b603aa20-aac9-4b43-91f9-885f100bae62"
                        },
                        {
                            "filename": "second.kicad_sch",
                            "name": "Second",
                            "uuid": "28f865a0-4433-4a53-bbd7-b62f276848e4"
                        }
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();

        let (is_error, body) =
            call_served("list_net_chains", json!({ "schematic": toplevel })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["count"], 0);
        assert_eq!(body["net_chains"], json!([]));
        assert!(body.get("note").is_none(), "{body:#}");

        let expected_first = toplevel.display().to_string();
        for (label, target) in [("second top-level", &second), ("child", &child)] {
            let (is_error, body) =
                call_served("list_net_chains", json!({ "schematic": target })).await;
            assert!(!is_error, "{label}: {body:#}");
            assert_eq!(body["count"], 0, "{label}: {body:#}");
            assert_eq!(body["net_chains"], json!([]), "{label}: {body:#}");
            let note = body["note"]
                .as_str()
                .unwrap_or_else(|| panic!("{label} missing note: {body:#}"));
            assert!(note.contains("first top-level sheet"), "{label}: {note}");
            assert!(
                note.contains(&expected_first),
                "{label}: expected {expected_first} in {note}"
            );
        }

        // Loose schematic with no owning .kicad_pro.
        let loose_dir = tempfile::tempdir().unwrap();
        let loose = loose_dir.path().join("ecc83_multiunit.kicad_sch");
        std::fs::copy(fixture_path("ecc83_multiunit.kicad_sch"), &loose).unwrap();
        let (is_error, body) = call_served("list_net_chains", json!({ "schematic": loose })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["count"], 0);
        let note = body["note"].as_str().expect("loose schematic note");
        assert!(note.contains("first top-level sheet"), "{note}");
        assert!(note.contains("no owning .kicad_pro"), "{note}");

        // Unconfirmed ownership: sibling .kicad_pro whose root schematic is missing.
        let unconfirmed_dir = tempfile::tempdir().unwrap();
        let unconfirmed = unconfirmed_dir.path().join("ecc83_multiunit.kicad_sch");
        std::fs::copy(fixture_path("ecc83_multiunit.kicad_sch"), &unconfirmed).unwrap();
        std::fs::write(unconfirmed_dir.path().join("other.kicad_pro"), "{}").unwrap();
        let (is_error, body) =
            call_served("list_net_chains", json!({ "schematic": unconfirmed })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["count"], 0);
        let note = body["note"].as_str().expect("unconfirmed note");
        assert!(note.contains("first top-level sheet"), "{note}");
        assert!(note.contains("could not be confirmed"), "{note}");

        // Shared secondary top-level sheet owned by two projects in one folder.
        let shared_dir = tempfile::tempdir().unwrap();
        let alpha = shared_dir.path().join("alpha.kicad_sch");
        let beta = shared_dir.path().join("beta.kicad_sch");
        let shared = shared_dir.path().join("shared.kicad_sch");
        std::fs::copy(
            fixture_path("top_level_sheets_kicad10/second.kicad_sch"),
            &alpha,
        )
        .unwrap();
        std::fs::copy(
            fixture_path("top_level_sheets_kicad10/second.kicad_sch"),
            &beta,
        )
        .unwrap();
        std::fs::copy(fixture_path("ecc83_multiunit.kicad_sch"), &shared).unwrap();
        for (pro_name, first_name) in [
            ("alpha.kicad_pro", "alpha.kicad_sch"),
            ("beta.kicad_pro", "beta.kicad_sch"),
        ] {
            std::fs::write(
                shared_dir.path().join(pro_name),
                json!({
                    "schematic": {
                        "top_level_sheets": [
                            {
                                "filename": first_name,
                                "name": "First",
                                "uuid": "611adf86-3690-4960-a96b-31b4bdfb37a4"
                            },
                            {
                                "filename": "shared.kicad_sch",
                                "name": "Shared",
                                "uuid": "28f865a0-4433-4a53-bbd7-b62f276848e4"
                            }
                        ]
                    }
                })
                .to_string(),
            )
            .unwrap();
        }
        let (is_error, body) = call_served("list_net_chains", json!({ "schematic": shared })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["count"], 0);
        let note = body["note"].as_str().expect("shared sheet note");
        assert!(note.contains("first top-level sheet"), "{note}");
        assert!(note.contains(&alpha.display().to_string()), "{note}");
        assert!(note.contains(&beta.display().to_string()), "{note}");
    }

    #[tokio::test]
    async fn refuses_invalid_arguments_missing_files_and_malformed_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let sch_path = fixture_path("net_chains_kicad11.kicad_sch");
        let pcb_path = fixture_path("net_chains_kicad11.kicad_pcb");

        // Invalid arguments pinned by kind (and field when returned by handler).
        for (label, args, expected_field) in [
            ("neither", json!({}), Some("schematic")),
            (
                "both",
                json!({ "schematic": sch_path, "board": pcb_path }),
                Some("schematic"),
            ),
            (
                "empty schematic",
                json!({ "schematic": "   " }),
                Some("schematic"),
            ),
            ("empty board", json!({ "board": "   " }), Some("board")),
            (
                "dir as schematic",
                json!({ "schematic": dir.path() }),
                Some("schematic"),
            ),
            (
                "dir as board",
                json!({ "board": dir.path() }),
                Some("board"),
            ),
            ("non-string schematic", json!({ "schematic": 123 }), None),
            ("non-string board", json!({ "board": true }), None),
            ("unknown arg", json!({ "board": pcb_path, "foo": 1 }), None),
        ] {
            let (is_error, body) = call_served("list_net_chains", args).await;
            assert!(is_error, "{label}: expected error, got {body:#}");
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{label}: {body:#}"
            );
            if let Some(field) = expected_field {
                assert_eq!(body["error"]["field"], field, "{label}: {body:#}");
            }
        }

        // Missing files.
        for (field, filename) in [
            ("schematic", "missing.kicad_sch"),
            ("board", "missing.kicad_pcb"),
        ] {
            let missing = dir.path().join(filename);
            let (is_error, body) = call_served("list_net_chains", json!({ field: missing })).await;
            assert!(is_error, "{field}: {body:#}");
            assert_eq!(body["error"]["kind"], "file_not_found", "{field}: {body:#}");
        }

        // Invalid UTF-8.
        let bad_utf8_sch = dir.path().join("bad_utf8.kicad_sch");
        let bad_utf8_pcb = dir.path().join("bad_utf8.kicad_pcb");
        std::fs::write(&bad_utf8_sch, [0xff, 0xfe, 0xfd]).unwrap();
        std::fs::write(&bad_utf8_pcb, [0xff, 0xfe, 0xfd]).unwrap();
        for (field, path) in [("schematic", &bad_utf8_sch), ("board", &bad_utf8_pcb)] {
            let (is_error, body) = call_served("list_net_chains", json!({ field: path })).await;
            assert!(is_error, "{field}: {body:#}");
            assert_eq!(body["error"]["kind"], "malformed_file", "{field}: {body:#}");
        }

        // Broken S-expression (truncated real fixtures).
        let trunc_sch = dir.path().join("trunc.kicad_sch");
        let trunc_pcb = dir.path().join("trunc.kicad_pcb");
        std::fs::write(&trunc_sch, &SCH_FIXTURE[..SCH_FIXTURE.len() / 2]).unwrap();
        std::fs::write(&trunc_pcb, &PCB_FIXTURE[..PCB_FIXTURE.len() / 2]).unwrap();
        for (field, path) in [("schematic", &trunc_sch), ("board", &trunc_pcb)] {
            let (is_error, body) = call_served("list_net_chains", json!({ field: path })).await;
            assert!(is_error, "{field}: {body:#}");
            assert_eq!(body["error"]["kind"], "malformed_file", "{field}: {body:#}");
        }

        // Wrong document type.
        for (field, path) in [("schematic", &pcb_path), ("board", &sch_path)] {
            let (is_error, body) = call_served("list_net_chains", json!({ field: path })).await;
            assert!(is_error, "{field}: {body:#}");
            assert_eq!(body["error"]["kind"], "malformed_file", "{field}: {body:#}");
        }

        // Malformed net_chain / net_chains clauses derived from real KiCad 11 fixtures.
        let bad_chain_sch = dir.path().join("bad_chain.kicad_sch");
        std::fs::write(
            &bad_chain_sch,
            SCH_FIXTURE.replacen("(from \"U2\" \"6\")", "(from \"U2\")", 1),
        )
        .unwrap();
        let (is_error, body) =
            call_served("list_net_chains", json!({ "schematic": bad_chain_sch })).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");

        let bad_chain_pcb = dir.path().join("bad_chain.kicad_pcb");
        std::fs::write(
            &bad_chain_pcb,
            PCB_FIXTURE.replacen("(name \"CHAIN_1\")", "", 1),
        )
        .unwrap();
        let (is_error, body) =
            call_served("list_net_chains", json!({ "board": bad_chain_pcb })).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");
    }

    #[tokio::test]
    async fn closed_board_mutators_preserve_net_chains_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("net_chains_kicad11.kicad_pcb");
        std::fs::write(&board, PCB_FIXTURE).unwrap();

        let extract_chains = |text: &str| {
            let start = text.find("\t(net_chains").expect("net_chains start");
            let end = text
                .rfind("\t(embedded_fonts")
                .expect("embedded_fonts start");
            text[start..end].to_string()
        };
        let original_chains_block = extract_chains(PCB_FIXTURE);
        let (_, before_list) = call_served("list_net_chains", json!({ "board": board })).await;

        let (is_error, page_body) =
            call_served("set_board_page", json!({ "board": board, "size": "A3" })).await;
        assert!(!is_error, "{page_body:#}");

        let (is_error, move_body) = call_served(
            "move_component",
            json!({ "board": board, "reference": "R1", "x": 110.0, "y": 110.0 }),
        )
        .await;
        assert!(!is_error, "{move_body:#}");

        let after_text = std::fs::read_to_string(&board).unwrap();
        assert_eq!(extract_chains(&after_text), original_chains_block);
        let (is_error, after_list) =
            call_served("list_net_chains", json!({ "board": board })).await;
        assert!(!is_error, "{after_list:#}");
        assert_eq!(after_list["net_chains"], before_list["net_chains"]);
    }
}
