//! #1426: `add_layer` keeps a board's copper loadable. KiCad loads only an
//! even copper count (`parseLayers`) and keeps only `F.Cu`,
//! `In1.Cu`..`In<N-2>.Cu` and `B.Cu` through Board Setup, so a call that would
//! leave anything else is refused, `layer_names` adds a pair in one write, and
//! new copper goes into the leading copper run where KiCad writes it.

use super::*;
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;

const F_CU: &str = "(0 \"F.Cu\" signal)";
const B_CU: &str = "(2 \"B.Cu\" signal)";
const IN1: &str = "(4 \"In1.Cu\" signal)";
const IN2: &str = "(6 \"In2.Cu\" signal)";
const EDGE: &str = "(25 \"Edge.Cuts\" user)";
const CRTYD: &str = "(31 \"F.CrtYd\" user \"F.Courtyard\")";
/// An inner layer an older `add_layer` appended after the technical layers,
/// with a user name that must survive the move into the copper run.
const IN1_APPENDED: &str = "(4 \"In1.Cu\" signal \"Plane\")";

const TWO: &[&str] = &[F_CU, B_CU, EDGE, CRTYD];
const FOUR: &[&str] = &[F_CU, IN1, IN2, B_CU, EDGE, CRTYD];
/// Three copper layers, as `add_layer` left a two-layer board before #1426.
const ODD: &[&str] = &[F_CU, B_CU, EDGE, CRTYD, IN1_APPENDED];
/// Four copper layers with the inner two out of KiCad's order.
const SWAPPED: &[&str] = &[F_CU, IN2, IN1, B_CU, EDGE, CRTYD];

/// A KiCad 10 board (tab indent) with these layer entries.
fn board(entries: &[&str], newline: &str, indent: &str) -> String {
    let mut text = format!("(kicad_pcb{newline}{indent}(version 20260206){newline}{indent}(layers");
    for entry in entries {
        text.push_str(&format!("{newline}{indent}{indent}{entry}"));
    }
    text.push_str(&format!("{newline}{indent}){newline}){newline}"));
    text
}

async fn served_handler() -> McpHandler {
    crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn add_layer(
    handler: &McpHandler,
    arguments: serde_json::Value,
) -> (bool, serde_json::Value) {
    let result = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1426,
            "method": "tools/call",
            "params": {"name": "add_layer", "arguments": arguments}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        result["isError"].as_bool().unwrap_or(false),
        serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    )
}

/// The layer table's entries as written, in file order: (name, entry text).
fn entries(content: &str) -> Vec<(String, String)> {
    let start = content.find("(layers").unwrap();
    let close = close_of_block(content, start).unwrap();
    let mut out = Vec::new();
    let mut pos = start + "(layers".len();
    while let Some(offset) = content[pos..close].find('(') {
        let open = pos + offset;
        let end = close_of_block(content, open).unwrap() + 1;
        let text = &content[open..end];
        let name = copperpour_sexp::layers::table_layers(
            &parse_sexp(&format!("(layers {text})")).unwrap(),
        )[0]
        .name
        .clone();
        out.push((name, text.to_string()));
        pos = end;
    }
    out
}

enum Expect {
    /// Written; the copper names in file order.
    Written(&'static [&'static str]),
    /// Refused with `invalid_argument` on `field`, the message containing
    /// the first text and not the second.
    Refused(&'static str, &'static str, Option<&'static str>),
}

#[tokio::test]
async fn add_layer_keeps_the_copper_count_even_and_without_gaps() {
    use Expect::{Refused, Written};
    let pair: &[&str] = &["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"];
    let cases: Vec<(&str, &[&str], serde_json::Value, Expect)> = vec![
        (
            "one inner layer on two",
            TWO,
            json!({"layer_name": "In1.Cu"}),
            Refused(
                "layer_name",
                "would leave the board 3 copper layers (F.Cu, In1.Cu, B.Cu). KiCad loads only \
                 an even copper count, and saves an odd one into a file it cannot open again. \
                 Add In2.Cu with it in one call: layer_names [\"In1.Cu\",\"In2.Cu\"]. Nothing \
                 was written.",
                None,
            ),
        ),
        (
            "the hint repeats the caller's type",
            TWO,
            json!({"layer_name": "In1.Cu", "layer_type": "power"}),
            Refused(
                "layer_name",
                "layer_names [\"In1.Cu\",\"In2.Cu\"], layer_type \"power\". Nothing was \
                 written.",
                None,
            ),
        ),
        (
            "the pair",
            TWO,
            json!({"layer_names": ["In1.Cu", "In2.Cu"]}),
            Written(pair),
        ),
        (
            "the pair in either order",
            TWO,
            json!({"layer_names": ["In2.Cu", "In1.Cu"]}),
            Written(pair),
        ),
        (
            "two to six",
            TWO,
            json!({"layer_names": ["In3.Cu", "In1.Cu", "In4.Cu", "In2.Cu"]}),
            Written(&["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "B.Cu"]),
        ),
        (
            "four to six",
            FOUR,
            json!({"layer_names": ["In3.Cu", "In4.Cu"], "layer_type": "power"}),
            Written(&["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "B.Cu"]),
        ),
        (
            "an odd board repaired, its appended layer moved into the run",
            ODD,
            json!({"layer_name": "In2.Cu"}),
            Written(pair),
        ),
        (
            "B.Cu before F.Cu",
            &[B_CU, F_CU, EDGE, CRTYD],
            json!({"layer_names": ["In1.Cu", "In2.Cu"]}),
            Written(pair),
        ),
        (
            "B.Cu after a technical layer, outside the copper run",
            &[F_CU, EDGE, B_CU, CRTYD],
            json!({"layer_names": ["In1.Cu", "In2.Cu"]}),
            Written(pair),
        ),
        (
            "copper out of order is written in KiCad's order",
            SWAPPED,
            json!({"layer_names": ["In3.Cu", "In4.Cu"]}),
            Written(&["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "B.Cu"]),
        ),
        (
            "another layer leaves copper out of order as it is",
            SWAPPED,
            json!({"layer_name": "User.1"}),
            Written(&["F.Cu", "In2.Cu", "In1.Cu", "B.Cu"]),
        ),
        (
            "an odd board left odd",
            ODD,
            json!({"layer_names": ["In2.Cu", "In3.Cu"]}),
            Refused(
                "layer_names",
                "5 copper layers (F.Cu, In1.Cu, In2.Cu, In3.Cu, B.Cu)",
                None,
            ),
        ),
        (
            "an odd count with no single layer missing gets no hint",
            TWO,
            json!({"layer_name": "In5.Cu"}),
            Refused(
                "layer_name",
                "3 copper layers (F.Cu, In5.Cu, B.Cu)",
                Some("layer_names ["),
            ),
        ),
        (
            "a pair after a gap",
            TWO,
            json!({"layer_names": ["In3.Cu", "In4.Cu"]}),
            Refused(
                "layer_names",
                "would leave the copper layers F.Cu, In3.Cu, In4.Cu, B.Cu. KiCad's Board Setup \
                 keeps only F.Cu, In1.Cu..In<N-2>.Cu and B.Cu enabled",
                None,
            ),
        ),
        (
            "a gap on four",
            FOUR,
            json!({"layer_names": ["In4.Cu", "In5.Cu"]}),
            Refused(
                "layer_names",
                "F.Cu, In1.Cu, In2.Cu, In4.Cu, In5.Cu, B.Cu",
                None,
            ),
        ),
        (
            "a layer the board has",
            FOUR,
            json!({"layer_names": ["In2.Cu", "In3.Cu"]}),
            Refused(
                "layer_names",
                "'In2.Cu' is already in the board's layer table",
                None,
            ),
        ),
        (
            "a name twice",
            TWO,
            json!({"layer_names": ["In1.Cu", "In1.Cu"]}),
            Refused("layer_names", "names 'In1.Cu' twice", None),
        ),
        (
            "both arguments",
            TWO,
            json!({"layer_name": "User.1", "layer_names": ["User.2"]}),
            Refused("layer_names", "not both", None),
        ),
        (
            "neither argument",
            TWO,
            json!({}),
            Refused("layer_name", "missing", None),
        ),
        (
            "no names",
            TWO,
            json!({"layer_names": []}),
            Refused("layer_names", "at least one layer", None),
        ),
        (
            "a type for every name",
            TWO,
            json!({"layer_names": ["In1.Cu", "In2.Cu", "User.1"], "layer_type": "power"}),
            Refused(
                "layer_type",
                "KiCad does not give User.1 the type 'power'",
                None,
            ),
        ),
        (
            "Rescue among the names",
            TWO,
            json!({"layer_names": ["In1.Cu", "Rescue"]}),
            Refused("layer_names", "drops it at its next save", None),
        ),
        (
            "a name KiCad does not define",
            TWO,
            json!({"layer_names": ["In1.Cu", "Inner1"]}),
            Refused("layer_names", "'Inner1' is not a KiCAD layer name", None),
        ),
        (
            "copper and another layer",
            TWO,
            json!({"layer_names": ["User.1", "In1.Cu", "In2.Cu"]}),
            Written(pair),
        ),
        (
            "another layer on an odd board is no copper change",
            ODD,
            json!({"layer_name": "User.1"}),
            Written(&["F.Cu", "B.Cu", "In1.Cu"]),
        ),
    ];

    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    for (what, table, mut arguments, expect) in cases {
        let path = dir.path().join("board.kicad_pcb");
        let before = board(table, "\n", "\t");
        std::fs::write(&path, &before).unwrap();
        arguments["board"] = json!(path);
        let (is_error, body) = add_layer(&handler, arguments.clone()).await;
        let after = std::fs::read_to_string(&path).unwrap();
        match expect {
            Refused(field, text, absent) => {
                assert!(is_error, "{what}: {body}");
                assert_eq!(body["error"]["kind"], "invalid_argument", "{what}: {body}");
                assert_eq!(body["error"]["field"], field, "{what}: {body}");
                let message = body["message"].as_str().unwrap();
                assert!(message.contains(text), "{what}: {message}");
                if let Some(absent) = absent {
                    assert!(!message.contains(absent), "{what}: {message}");
                }
                assert_eq!(after, before, "{what}: a refusal wrote");
            }
            Written(copper) => {
                assert!(!is_error, "{what}: {body}");
                let (old, new) = (entries(&before), entries(&after));
                let names = new
                    .iter()
                    .filter(|(name, _)| name.ends_with(".Cu"))
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>();
                assert_eq!(names, copper, "{what}");
                // Every entry the table had is still there, as it was written.
                for entry in &old {
                    assert_eq!(
                        new.iter().filter(|e| *e == entry).count(),
                        1,
                        "{what}: {entry:?} lost or changed"
                    );
                }
                // The other layers keep their order, new ones after them.
                let others = |list: &[(String, String)]| {
                    list.iter()
                        .filter(|(name, _)| !name.ends_with(".Cu"))
                        .cloned()
                        .collect::<Vec<_>>()
                };
                assert_eq!(
                    others(&new)[..others(&old).len()],
                    others(&old)[..],
                    "{what}"
                );
                let adds_copper = new.len() > old.len()
                    && copper.len() > old.iter().filter(|(name, _)| name.ends_with(".Cu")).count();
                if adds_copper {
                    // The copper is the table's leading run, where KiCad counts it.
                    let run = new
                        .iter()
                        .take_while(|(name, _)| name.ends_with(".Cu"))
                        .count();
                    assert_eq!(run, copper.len(), "{what}: copper outside the leading run");
                    // And the run is the one KiCad reads and writes: each copper
                    // layer once, an even count, F.Cu, In1.Cu.., B.Cu.
                    crate::tools::pcb_board::layers::check_written_copper(&after, &[])
                        .unwrap_or_else(|reason| panic!("{what}: {reason}"));
                }
                parse_sexp(&after).unwrap();
            }
        }
    }
}

/// The run is written with the whitespace the file already has before its
/// entries: KiCad 9's two spaces, KiCad 10's tabs, LF or CRLF.
#[tokio::test]
async fn the_copper_run_keeps_the_files_own_layout() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    for (newline, indent) in [("\n", "\t"), ("\n", "  "), ("\r\n", "\t")] {
        for (table, arguments, written) in [
            (
                TWO,
                json!({"layer_names": ["In1.Cu", "In2.Cu"]}),
                vec![F_CU, IN1, IN2, B_CU, EDGE, CRTYD],
            ),
            (
                ODD,
                json!({"layer_name": "In2.Cu"}),
                vec![F_CU, IN1_APPENDED, IN2, B_CU, EDGE, CRTYD],
            ),
        ] {
            let path = dir.path().join("board.kicad_pcb");
            std::fs::write(&path, board(table, newline, indent)).unwrap();
            let mut arguments = arguments;
            arguments["board"] = json!(path);
            let (is_error, body) = add_layer(&handler, arguments).await;
            assert!(!is_error, "{body}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                board(&written, newline, indent),
                "{newline:?} {indent:?}"
            );
        }
    }
}

/// A block KiCad would not write, on one line, gets its copper run on that
/// line too.
#[tokio::test]
async fn the_copper_run_of_a_one_line_block_stays_on_its_line() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    let one_line = |entries: &[&str]| {
        format!(
            "(kicad_pcb (version 20260206) (layers {}))\n",
            entries.join(" ")
        )
    };
    std::fs::write(&path, one_line(&[F_CU, B_CU, EDGE])).unwrap();
    let (is_error, body) = add_layer(
        &handler,
        json!({"board": path, "layer_names": ["In1.Cu", "In2.Cu"]}),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        one_line(&[F_CU, IN1, IN2, B_CU, EDGE])
    );
}

/// Something other than a layer entry in the table is not moved around: the
/// call is refused as a malformed file and nothing is written.
#[tokio::test]
async fn a_table_with_a_stray_token_is_refused() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    let before = board(&[F_CU, "stray", B_CU, EDGE], "\n", "\t");
    std::fs::write(&path, &before).unwrap();
    let (is_error, body) = add_layer(
        &handler,
        json!({"board": path, "layer_names": ["In1.Cu", "In2.Cu"]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("the (layers) table holds something other than layer entries"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

/// A copper layer the table names twice is refused when the call adds
/// copper: in the copper run KiCad counts both entries, so the count written
/// would not be the count checked. KiCad 10.0.8 loads a repeat past the run;
/// a repeat in the run it saves once, into a file it cannot open again. A call
/// that adds no copper is written as before.
#[tokio::test]
async fn a_table_naming_a_copper_layer_twice_is_refused() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    for (what, table, arguments, repeated) in [
        (
            "an odd board, its inner layer twice",
            &[F_CU, B_CU, EDGE, CRTYD, IN1_APPENDED, IN1_APPENDED][..],
            json!({"layer_name": "In2.Cu"}),
            "In1.Cu",
        ),
        (
            "a four-layer board, In2.Cu again after the technical layers",
            &[F_CU, IN1, IN2, B_CU, EDGE, CRTYD, IN2][..],
            json!({"layer_names": ["In3.Cu", "In4.Cu"]}),
            "In2.Cu",
        ),
        (
            "In1.Cu twice in the copper run, which KiCad counts as four",
            &[F_CU, IN1, IN1, B_CU, EDGE, CRTYD][..],
            json!({"layer_name": "In2.Cu"}),
            "In1.Cu",
        ),
    ] {
        let before = board(table, "\n", "\t");
        std::fs::write(&path, &before).unwrap();
        let mut arguments = arguments;
        arguments["board"] = json!(path);
        let (is_error, body) = add_layer(&handler, arguments).await;
        assert!(is_error, "{what}: {body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{what}: {body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains(&format!("the (layers) table names '{repeated}' twice")),
            "{what}: {body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "{what}");

        let (is_error, body) =
            add_layer(&handler, json!({"board": path, "layer_name": "User.1"})).await;
        assert!(!is_error, "{what}: {body}");
        let mut written = table.to_vec();
        written.push("(39 \"User.1\" user)");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            board(&written, "\n", "\t"),
            "{what}"
        );
    }
}

/// The last check before a copper write reads the text the way KiCad loads
/// it, so it refuses what the checks on names would let through.
#[test]
fn the_written_copper_run_is_checked_as_kicad_reads_it() {
    use crate::tools::pcb_board::layers::check_written_copper;
    const IN3: &str = "(8 \"In3.Cu\" signal)";
    const IN4: &str = "(10 \"In4.Cu\" signal)";
    for (what, table, fault) in [
        ("two layers", &[F_CU, B_CU, EDGE][..], None),
        (
            "four layers",
            &[F_CU, IN1, IN2, B_CU, EDGE, CRTYD][..],
            None,
        ),
        (
            "three in the run",
            &[F_CU, IN1, B_CU, EDGE][..],
            Some("3 copper layers in the run"),
        ),
        (
            "one in the run",
            &[F_CU, EDGE][..],
            Some("1 copper layer in the run"),
        ),
        (
            "copper after the run",
            &[F_CU, B_CU, EDGE, IN1][..],
            Some("In1.Cu after the copper run"),
        ),
        (
            "a layer twice in the run",
            &[F_CU, IN1, IN1, B_CU][..],
            Some("In1.Cu twice"),
        ),
        (
            "inner layers out of order",
            &[F_CU, IN2, IN1, B_CU][..],
            Some("KiCad writes F.Cu, In1.Cu, In2.Cu, B.Cu"),
        ),
        (
            "a gap",
            &[F_CU, IN3, IN4, B_CU][..],
            Some("KiCad writes F.Cu, In1.Cu, In2.Cu, B.Cu"),
        ),
        (
            "B.Cu first",
            &[B_CU, IN1, IN2, F_CU][..],
            Some("KiCad writes F.Cu, In1.Cu, In2.Cu, B.Cu"),
        ),
    ] {
        let result = check_written_copper(&board(table, "\n", "\t"), &[]);
        match fault {
            None => assert_eq!(result, Ok(()), "{what}"),
            Some(text) => {
                let reason = result.expect_err(what);
                assert!(reason.contains(text), "{what}: {reason}");
            }
        }
    }
    assert!(check_written_copper("(kicad_pcb (layers", &[]).is_err());

    // KiCad reads the run by type (`parseLayer`, `LAYER::ParseType`), not by
    // name: a copper name with another type ends it, and an entry of a type
    // KiCad knows right after it is counted in it.
    for (what, table, fault) in [
        (
            "In1.Cu typed user in the run",
            &[F_CU, "(4 \"In1.Cu\" user)", IN2, B_CU, EDGE][..],
            "In1.Cu typed 'user' in the copper run",
        ),
        (
            "a user layer typed front right after B.Cu",
            &[F_CU, B_CU, "(39 \"User.1\" front)", EDGE][..],
            "User.1 typed 'front' right after the copper run",
        ),
        (
            "a user layer typed auxiliary right after B.Cu",
            &[F_CU, B_CU, "(39 \"User.1\" auxiliary)"][..],
            "User.1 typed 'auxiliary' right after the copper run",
        ),
    ] {
        let reason = check_written_copper(&board(table, "\n", "\t"), &[]).expect_err(what);
        assert!(reason.contains(fault), "{what}: {reason}");
    }
    // A front layer further down is not in the run.
    assert_eq!(
        check_written_copper(
            &board(&[F_CU, B_CU, EDGE, "(39 \"User.1\" front)"], "\n", "\t"),
            &[]
        ),
        Ok(())
    );

    // Every layer the call adds must be in the table written.
    let written = board(&[F_CU, IN1, IN2, B_CU, EDGE], "\n", "\t");
    assert_eq!(
        check_written_copper(&written, &["In1.Cu", "In2.Cu"]),
        Ok(())
    );
    let reason = check_written_copper(&written, &["In3.Cu"]).unwrap_err();
    assert!(
        reason.contains("would not write In3.Cu into the board's layer table"),
        "{reason}"
    );
}

/// A table the checks on names accept but KiCad reads differently reaches
/// the last check through the served handler: `In1.Cu` typed `user` ends
/// KiCad's copper run after `F.Cu`.
#[tokio::test]
async fn a_copper_layer_typed_user_is_refused_before_the_write() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    let before = board(
        &[F_CU, "(4 \"In1.Cu\" user)", IN2, B_CU, EDGE, CRTYD],
        "\n",
        "\t",
    );
    std::fs::write(&path, &before).unwrap();
    let (is_error, body) = add_layer(
        &handler,
        json!({"board": path, "layer_names": ["In3.Cu", "In4.Cu"]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("In1.Cu typed 'user' in the copper run"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

/// `layer_names` answers with every layer it wrote; `layer_name` keeps its
/// answer.
#[tokio::test]
async fn add_layer_reports_each_layer_written() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, board(TWO, "\n", "\t")).unwrap();
    let (is_error, body) = add_layer(
        &handler,
        json!({"board": path, "layer_names": ["In1.Cu", "In2.Cu"], "layer_type": "mixed"}),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(
        body,
        json!({"added_layers": [
            {"name": "In1.Cu", "id": 4, "type": "mixed"},
            {"name": "In2.Cu", "id": 6, "type": "mixed"}
        ]})
    );
    let (is_error, body) =
        add_layer(&handler, json!({"board": path, "layer_name": "User.1"})).await;
    assert!(!is_error, "{body}");
    assert_eq!(
        body,
        json!({"added_layer": "User.1", "id": 39, "type": "user"})
    );
}

/// KiCad 10 creates new projects with a minimal `(kicad_pcb ...)` stub that
/// omits `(layers)`. `add_layer` synthesizes KiCad's default 2-layer table and
/// inserts the requested pair in one write (#1742).
#[tokio::test]
async fn add_layer_expands_empty_kicad_10_board_stub() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty_stub.kicad_pcb");
    std::fs::write(
        &path,
        "(kicad_pcb (version 20260206) (generator \"pcbnew\") (generator_version \"10.0\"))\n",
    )
    .unwrap();

    let (is_error, body) = add_layer(
        &handler,
        json!({"board": path, "layer_names": ["In1.Cu", "In2.Cu"]}),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(
        body,
        json!({"added_layers": [
            {"name": "In1.Cu", "id": 4, "type": "signal"},
            {"name": "In2.Cu", "id": 6, "type": "signal"}
        ]})
    );
    let saved = std::fs::read_to_string(&path).unwrap();
    let tree = copperpour_sexp::parser::parse_sexp(&saved).unwrap();
    let layers = copperpour_sexp::layers::layers(&tree);
    let copper: Vec<_> = layers
        .iter()
        .filter(|l| l.is_copper())
        .map(|l| l.name.as_str())
        .collect();
    assert_eq!(copper, vec!["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]);
    assert!(layers.iter().any(|l| l.name == "Edge.Cuts"));
    assert!(layers.iter().any(|l| l.name == "F.Mask"));
}
