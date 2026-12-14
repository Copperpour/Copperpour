use super::*;

// Both indent styles, same content: KiCad 9 writes two spaces, 10 writes tabs.
const SPACES: &str =
    "(kicad_pcb\n  (layers\n    (0 \"F.Cu\" signal)\n    (2 \"B.Cu\" signal)\n  )\n)";
const TABS: &str =
    "(kicad_pcb\n\t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(2 \"B.Cu\" signal)\n\t)\n)";

fn layers_close(content: &str) -> usize {
    close_of_block(content, content.find("(layers").unwrap()).unwrap()
}

#[test]
fn close_of_block_finds_the_same_close_under_either_indent() {
    for content in [SPACES, TABS] {
        let close = layers_close(content);
        // Everything up to the close balances, and the block ends after the
        // last entry rather than inside the first one.
        assert_eq!(&content[close..close + 1], ")");
        assert!(content[..close].contains("B.Cu"));
    }
}

#[test]
fn close_of_block_is_not_the_first_paren_in_the_block() {
    // The old probe fell back to the first ')' — the close of entry one —
    // and wrote the new layer inside it.
    let content = TABS;
    let start = content.find("(layers").unwrap();
    let first = start + content[start..].find(')').unwrap();
    assert_ne!(layers_close(content), first);
}

#[test]
fn close_of_block_ignores_parens_inside_strings() {
    let content = "(kicad_pcb\n\t(layers\n\t\t(0 \"F.Cu)(\" signal)\n\t)\n)";
    let close = layers_close(content);
    assert!(content[..close].contains("F.Cu)("));
}

#[test]
fn close_of_block_refuses_an_unbalanced_block() {
    assert_eq!(close_of_block("(layers\n\t(0 \"F.Cu\" signal)", 0), None);
}

#[test]
fn entry_indent_matches_the_file() {
    assert_eq!(
        entry_indent(SPACES, SPACES.find("(layers").unwrap()).as_deref(),
        Some("    ")
    );
    assert_eq!(
        entry_indent(TABS, TABS.find("(layers").unwrap()).as_deref(),
        Some("\t\t")
    );
}

#[test]
fn entry_indent_declines_an_empty_block_rather_than_guessing() {
    let empty = "(kicad_pcb\n\t(layers\n\t)\n)";
    assert_eq!(entry_indent(empty, empty.find("(layers").unwrap()), None);
}

#[test]
fn layers_canonical_names_match_kicads_own_enum() {
    // Guards copperpour_sexp::layers::is_canonical_name against drift: the
    // authority is KiCAD's BoardLayer enum, shipped in the API protos.
    // Variant name -> file name is `BL_` off, remaining `_` to `.`.
    use copperpour_ipc::proto::kiapi::board::types::BoardLayer;
    let sentinels = ["BL_UNKNOWN", "BL_UNDEFINED", "BL_UNSELECTED"];
    let mut checked = 0;
    for i in 0..=200i32 {
        let Ok(layer) = BoardLayer::try_from(i) else {
            continue;
        };
        let variant = layer.as_str_name();
        if sentinels.contains(&variant) {
            continue;
        }
        let name = variant.trim_start_matches("BL_").replacen('_', ".", 1);
        assert!(
            copperpour_sexp::layers::is_canonical_name(&name),
            "{variant} maps to '{name}', which is_canonical_name rejects"
        );
        checked += 1;
    }
    // Cheap guard against the loop silently matching nothing.
    assert!(checked > 90, "only {checked} layers checked");
}

/// #907 and #1426 through the served dispatch: eleven layers added to a KiCad
/// 10 board, inner copper in pairs, get the ids and types KiCad 10.0.8 writes
/// for them when it resaves the board, and the copper is in the order KiCad
/// writes it (`add_layer_kicad10.README.md`).
#[tokio::test]
async fn add_layer_writes_the_ids_and_types_kicad_writes() {
    let kicad =
        include_str!("../../../../../copperpour-core/tests/fixtures/add_layer_kicad10.kicad_pcb");
    let table = |content: &str| {
        copperpour_sexp::layers::layers(&parse_sexp(content).unwrap())
            .into_iter()
            .map(|layer| (layer.name, (layer.id, layer.kind)))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let copper = |content: &str| {
        copperpour_sexp::layers::layers(&parse_sexp(content).unwrap())
            .into_iter()
            .filter(|layer| layer.is_copper())
            .map(|layer| layer.name)
            .collect::<Vec<_>>()
    };
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(
        &board,
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
        ),
    )
    .unwrap();
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    for (layer_names, layer_type) in [
        (&["User.1"][..], None),
        (&["In1.Cu", "In2.Cu"][..], None),
        (&["Eco1.User"][..], None),
        (&["User.2"][..], Some("front")),
        (&["In3.Cu", "In4.Cu"][..], Some("power")),
        (&["In5.Cu", "In6.Cu"][..], Some("jumper")),
        (&["In7.Cu", "In8.Cu"][..], Some("mixed")),
    ] {
        let mut arguments = match layer_names {
            [layer_name] => json!({"board": board, "layer_name": layer_name}),
            _ => json!({"board": board, "layer_names": layer_names}),
        };
        if let Some(layer_type) = layer_type {
            arguments["layer_type"] = json!(layer_type);
        }
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 907,
                "method": "tools/call",
                "params": {"name": "add_layer", "arguments": arguments}
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert_ne!(result["isError"], json!(true), "{result}");
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let added = match layer_names {
            [layer_name] => vec![(
                layer_name.to_string(),
                body["id"].clone(),
                body["type"].clone(),
            )],
            _ => body["added_layers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|layer| {
                    (
                        layer["name"].as_str().unwrap().to_string(),
                        layer["id"].clone(),
                        layer["type"].clone(),
                    )
                })
                .collect(),
        };
        assert_eq!(added.len(), layer_names.len(), "{body}");
        for (layer_name, id, kind) in added {
            let (kicad_id, kicad_kind) = &table(kicad)[&layer_name];
            assert_eq!(id, json!(kicad_id), "{layer_name}");
            assert_eq!(kind, json!(kicad_kind), "{layer_name}");
        }
    }
    let written = std::fs::read_to_string(&board).unwrap();
    assert_eq!(table(&written), table(kicad));
    assert_eq!(copper(&written), copper(kicad));
}
