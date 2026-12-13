//! #897: a dot where three or more wire exits meet at a wire end. The
//! expected dots are KiCad's rule (`JUNCTION_HELPERS::AnalyzePoint`),
//! corroborated by its demo corpus; see the fixture README. #136: a move
//! and a wire delete judge their dots by the same count. #570: so does a
//! split.

use crate::tools::sch_wiring::connections::*;
use crate::tools::sch_wiring::wires::*;
use crate::tools::ToolContext;
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    parser::parse_sexp,
    schematic::{extract_symbol_instances, extract_wires, parse_at, read_schematic, Wire},
    writer::{find_block_starts, find_block_with_leading_whitespace},
};
use serde_json::json;

use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use std::sync::Arc;

/// A KiCad-resaved sheet with no wires. See the fixture README for what
/// sits at each of these points.
const SHEET: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/wire_end_junctions_kicad10.kicad_sch"
);
const PIN_1: (f64, f64) = (152.4, 97.79);
/// `U1`'s output: pin 3 of both of its body styles.
const GATE_OUT: (f64, f64) = (198.12, 101.6);
const SHEET_PIN: (f64, f64) = (81.28, 147.32);
const BUS_ENTRY: (f64, f64) = (213.36, 147.32);
const T: (f64, f64) = (114.3, 101.6);

type Segment = ((f64, f64), (f64, f64));
/// A case's name, its wires, and the dots KiCad would draw.
type Case = (&'static str, Vec<Segment>, Vec<(f64, f64)>);
/// A `connect_passthrough` case: its name, the wires drawn first, the
/// stub's direction from `T`, and the dots KiCad would draw.
type StubCase = (&'static str, Vec<Segment>, &'static str, Vec<(f64, f64)>);
/// A `split_wire_at_point` case: its name, the wires drawn, whether their
/// dot is taken out, the split point, the dots after, and how many it adds.
type SplitCase = (
    &'static str,
    Vec<Segment>,
    bool,
    (f64, f64),
    Vec<(f64, f64)>,
    usize,
);

fn cases() -> Vec<Case> {
    vec![
        (
            "three wire ends at a T",
            vec![((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))],
            vec![T],
        ),
        (
            "a branch landing mid-span (control)",
            vec![((101.6, 101.6), (127.0, 101.6)), (T, (114.3, 88.9))],
            vec![T],
        ),
        (
            "a wire laid across an existing wire end",
            vec![(T, (114.3, 88.9)), ((101.6, 101.6), (127.0, 101.6))],
            vec![T],
        ),
        (
            "four wire ends at a cross",
            vec![
                ((101.6, 101.6), T),
                (T, (127.0, 101.6)),
                (T, (114.3, 88.9)),
                ((114.3, 114.3), T),
            ],
            vec![T],
        ),
        (
            "two wire ends at a corner",
            vec![((101.6, 101.6), T), (T, (114.3, 88.9))],
            vec![],
        ),
        (
            "a duplicated segment leaves the same way twice",
            vec![
                ((101.6, 101.6), T),
                (T, (127.0, 101.6)),
                (T, (127.0, 101.6)),
            ],
            vec![],
        ),
        (
            "two wire ends at a pin tip",
            vec![((139.7, 97.79), PIN_1), (PIN_1, (152.4, 88.9))],
            vec![PIN_1],
        ),
        (
            "one wire end at a pin tip",
            vec![((139.7, 97.79), PIN_1)],
            vec![],
        ),
        (
            "a collinear overlap ending mid-span",
            vec![((101.6, 101.6), (127.0, 101.6)), (T, (120.65, 101.6))],
            vec![],
        ),
        (
            "one wire end at a pin both body styles put there",
            vec![(GATE_OUT, (210.82, 101.6))],
            vec![],
        ),
        (
            "two wire ends at a sheet pin",
            vec![(SHEET_PIN, (93.98, 147.32)), (SHEET_PIN, (81.28, 134.62))],
            vec![SHEET_PIN],
        ),
        (
            "two wire ends at a bus entry",
            vec![((200.66, 147.32), BUS_ENTRY), (BUS_ENTRY, (213.36, 134.62))],
            vec![BUS_ENTRY],
        ),
    ]
}

fn wire_json(((x1, y1), (x2, y2)): Segment) -> serde_json::Value {
    json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2 })
}

fn sheet() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wire_end_junctions_kicad10.kicad_sch");
    std::fs::write(&path, SHEET).unwrap();
    (dir, path)
}

fn assert_dots(case: &str, src: &str, expected: &[(f64, f64)]) {
    let got = copperpour_sexp::schematic::extract_junctions(&parse_sexp(src).unwrap());
    assert_eq!(got.len(), expected.len(), "{case}: {got:?}");
    for &(x, y) in expected {
        assert!(
            got.iter()
                .any(|&(gx, gy)| copperpour_sexp::geometry::points_coincident(x, y, gx, gy, 0.01)),
            "{case}: no dot at ({x}, {y}) in {got:?}"
        );
    }
}

/// The issue's table through the served `tools/call` boundary.
#[tokio::test]
async fn batch_add_wire_dots_three_exits_through_the_served_dispatch() {
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    for (case, wires, expected) in cases() {
        let (_dir, path) = sheet();
        let wires: Vec<_> = wires.into_iter().map(wire_json).collect();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 897,
                "method": "tools/call",
                "params": {
                    "name": "batch_add_wire",
                    "arguments": { "schematic": path.display().to_string(), "wires": wires }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{case}: {result}");
        assert_dots(case, &std::fs::read_to_string(&path).unwrap(), &expected);
    }
}

/// `connect_passthrough`'s stub from a point where wires already are,
/// through the served `tools/call` boundary (#137).
#[tokio::test]
async fn connect_passthrough_dots_its_stub_through_the_served_dispatch() {
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    let cases: [StubCase; 4] = [
        (
            "a stub from a corner",
            vec![((101.6, 101.6), T), (T, (114.3, 88.9))],
            "right",
            vec![T],
        ),
        (
            "a stub from mid-span",
            vec![((101.6, 101.6), (127.0, 101.6))],
            "up",
            vec![T],
        ),
        (
            "a stub from a T already dotted keeps one dot",
            vec![((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))],
            "down",
            vec![T],
        ),
        (
            "a stub straight on from one wire end (control)",
            vec![((101.6, 101.6), T)],
            "right",
            vec![],
        ),
    ];
    for (case, wires, direction, expected) in cases {
        let (_dir, path) = sheet();
        let schematic = path.display().to_string();
        let wires: Vec<_> = wires.into_iter().map(wire_json).collect();
        let stub = json!({
            "schematic": schematic,
            "net_name": "SIG",
            "x": T.0,
            "y": T.1,
            "direction": direction
        });
        for (name, arguments) in [
            (
                "batch_add_wire",
                json!({ "schematic": schematic, "wires": wires }),
            ),
            ("connect_passthrough", stub),
        ] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 137,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": arguments }
                }))
                .await
                .expect("tools/call receives a response");
            let result = response.result.expect("successful JSON-RPC response");
            assert_ne!(result["isError"], json!(true), "{case}, {name}: {result}");
        }
        let written = std::fs::read_to_string(&path).unwrap();
        assert_dots(case, &written, &expected);
        assert!(written.contains("(label \"SIG\""), "{case}: no label");
    }
}

/// `add_wire`, one wire per call.
#[tokio::test]
async fn add_wire_dots_three_exits() {
    let ctx = ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(ToolRouter::empty()),
    );
    for (case, wires, expected) in cases() {
        let (_dir, path) = sheet();
        for w in wires {
            let mut args = wire_json(w);
            args["schematic"] = json!(path.display().to_string());
            let result = handle_add_wire(&args, &ctx).await.unwrap();
            assert!(!result.is_error, "{case}: {:?}", result.content);
        }
        assert_dots(case, &std::fs::read_to_string(&path).unwrap(), &expected);
    }
}

/// The string path the routed tools take.
#[test]
fn insert_wire_with_junctions_dots_three_exits() {
    for (case, wires, expected) in cases() {
        let mut src = SHEET.to_string();
        for ((x1, y1), (x2, y2)) in wires {
            src = insert_wire_with_junctions(src, x1, y1, x2, y2);
        }
        assert_dots(case, &src, &expected);
    }
}

/// The stub path `connect_to_net` and its batch take.
#[test]
fn add_stub_wire_dots_three_exits() {
    for (case, wires, expected) in cases() {
        let (_dir, path) = sheet();
        let mut sch = cse::Schematic::load(&path).unwrap();
        let (_, tree) = read_schematic(&path).unwrap();
        let exits = crate::tools::junction_exit_points(&tree);
        for (a, b) in wires {
            add_stub_wire(&mut sch, &exits, a, b);
        }
        sch.overwrite().unwrap();
        assert_dots(case, &std::fs::read_to_string(&path).unwrap(), &expected);
    }
}

// #136: a move and a wire delete use the same exit count. Wire deletion
// also preserves a touched dot where that count omits a diagonal span.

async fn served() -> crate::mcp::handler::McpHandler {
    crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds")
}

/// One `tools/call`, which must succeed, and its first text.
async fn call(
    handler: &crate::mcp::handler::McpHandler,
    tool: &str,
    path: &std::path::Path,
    mut arguments: serde_json::Value,
) -> String {
    arguments["schematic"] = json!(path.display().to_string());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 136,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    assert_ne!(result["isError"], json!(true), "{tool}: {result}");
    result["content"][0]["text"].as_str().unwrap().to_string()
}

async fn draw(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    wires: &[Segment],
) {
    let wires: Vec<_> = wires.iter().copied().map(wire_json).collect();
    call(handler, "batch_add_wire", path, json!({ "wires": wires })).await;
}

/// Moves `R1` to `(x, y)`, which puts its pin 1 at `(x, y - 3.81)`, and
/// returns (added, pruned).
async fn move_r1(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    (x, y): (f64, f64),
) -> (serde_json::Value, serde_json::Value) {
    let text = call(
        handler,
        "move_schematic_component",
        path,
        json!({ "reference": "R1", "x": x, "y": y }),
    )
    .await;
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    (
        body["junctions_added_count"].clone(),
        body["junctions_pruned_count"].clone(),
    )
}

fn file(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The issue's reproduction: pin 1 moved onto a corner makes three exits
/// and gets a dot. Moved off again, it leaves two, and the dot goes.
#[tokio::test]
async fn a_pin_moved_onto_a_corner_gets_a_dot_and_takes_it_away() {
    let handler = served().await;
    let (_dir, path) = sheet();
    draw(&handler, &path, &[((101.6, 101.6), T), (T, (114.3, 88.9))]).await;
    assert_dots("the corner alone", &file(&path), &[]);

    let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
    assert_eq!(counts, (json!(1), json!(0)), "moved onto the corner");
    assert_dots("pin 1 on the corner", &file(&path), &[T]);

    let counts = move_r1(&handler, &path, (152.4, 101.6)).await;
    assert_eq!(counts, (json!(0), json!(1)), "moved back");
    assert_dots("pin 1 off the corner", &file(&path), &[]);
}

#[tokio::test]
async fn a_pin_moved_onto_a_corner_with_a_short_arm_gets_a_dot() {
    let handler = served().await;
    let (_dir, path) = sheet();
    draw(&handler, &path, &[((101.6, 101.6), T)]).await;
    call(
        &handler,
        "connect_to_net",
        &path,
        json!({"pin_x": T.0, "pin_y": T.1, "direction": "up",
               "stub_length": 0.005, "net": "SHORT_ARM"}),
    )
    .await;
    assert_dots("before moving the pin", &file(&path), &[]);
    assert_eq!(
        move_r1(&handler, &path, (114.3, 105.41)).await,
        (json!(1), json!(0))
    );
    assert_dots("pin on the corner with a short arm", &file(&path), &[T]);
}

/// Two wires crossing with nothing ending there are two nets. A pin
/// landing on the crossing gets no dot, which would join them.
#[tokio::test]
async fn a_pin_moved_onto_a_bare_crossing_gets_no_dot() {
    let handler = served().await;
    let (_dir, path) = sheet();
    let crossing = [
        ((101.6, 101.6), (127.0, 101.6)),
        ((114.3, 88.9), (114.3, 106.68)),
    ];
    draw(&handler, &path, &crossing).await;

    let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
    assert_eq!(counts, (json!(0), json!(0)));
    assert_dots("pin 1 on the crossing", &file(&path), &[]);
}

/// The comment on #136: deleting a T's branch leaves a corner, two exits.
#[tokio::test]
async fn deleting_a_tees_branch_prunes_its_dot() {
    let handler = served().await;
    let (_dir, path) = sheet();
    draw(
        &handler,
        &path,
        &[((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))],
    )
    .await;
    assert_dots("the T", &file(&path), &[T]);

    let text = call(
        &handler,
        "delete_schematic_wire",
        &path,
        json!({ "x1": 114.3, "y1": 101.6, "x2": 114.3, "y2": 88.9 }),
    )
    .await;
    assert_eq!(text, "Wire deleted. Removed 1 orphaned junction(s).");
    assert_dots("the corner left", &file(&path), &[]);
}

// The saved geometry and case names are documented beside the fixture.
const CROSS: (f64, f64) = (114.3, 50.8);
const CROSS_ARMS: [Segment; 4] = [
    ((101.6, 50.8), CROSS),
    (CROSS, (127.0, 50.8)),
    (CROSS, (114.3, 43.18)),
    ((114.3, 58.42), CROSS),
];
const DIAGONAL_TEE: (f64, f64) = (38.1, 50.8);
const DIAGONAL_BRANCH: Segment = (DIAGONAL_TEE, (45.72, 43.18));
const MIXED_BRANCH: Segment = (T, (127.0, 101.6));
const DIAGONAL_RAIL: Segment = ((76.2, 105.41), PIN_1);
const VACATED_DOT: (f64, f64) = (88.905, 104.136);

fn dotted_sheet() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wire_delete_dots_kicad10.kicad_sch");
    std::fs::write(
        &path,
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/wire_delete_dots_kicad10.kicad_sch"
        ),
    )
    .unwrap();
    (dir, path)
}

fn wire_uuid(wires: &[Wire], (a, b): Segment) -> &str {
    wires
        .iter()
        .find(|w| [(w.x1, w.y1), (w.x2, w.y2)] == [a, b])
        .expect("selected segment exists in the fixture")
        .uuid
        .as_deref()
        .unwrap()
}

fn assert_deleted_dots(
    before: &copperpour_sexp::SexpNode,
    after: &copperpour_sexp::SexpNode,
    pruned: &[(f64, f64)],
) -> Vec<String> {
    let (removed, survivors): (Vec<_>, Vec<_>) =
        before.find_all("junction").into_iter().partition(|dot| {
            let (x, y, _) = parse_at(dot).unwrap();
            pruned.contains(&(x, y))
        });
    assert_eq!(removed.len(), pruned.len(), "fixture has each expected dot");
    assert_eq!(
        after.find_all("junction"),
        survivors,
        "saved surviving dots"
    );
    let mut removed_ids: Vec<_> = removed
        .into_iter()
        .map(|dot| dot.find_str("uuid").unwrap().to_owned())
        .collect();
    removed_ids.sort_unstable();
    removed_ids
}

async fn compare_batch_wire_deletes(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    removed: &[Segment],
    pruned_dots: &[(f64, f64)],
) -> (tempfile::TempDir, std::path::PathBuf) {
    let (dir, dedicated_path) = dotted_sheet();
    std::fs::copy(path, &dedicated_path).unwrap();
    let before = parse_sexp(&file(path)).unwrap();
    let wires = extract_wires(&before);
    let uuids = removed
        .iter()
        .map(|&segment| wire_uuid(&wires, segment))
        .collect::<Vec<_>>();
    let mut results = Vec::new();
    for (tool, target) in [
        ("batch_delete_schematic_wire", dedicated_path.as_path()),
        ("batch_delete", path),
    ] {
        let text = call(handler, tool, target, json!({ "uuids": uuids })).await;
        let result: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(result["errors"], json!([]), "{tool}: {result}");
        let after = parse_sexp(&file(target)).unwrap();
        let pruned = assert_deleted_dots(&before, &after, pruned_dots);
        let surviving_wires = extract_wires(&after);
        assert_eq!(
            result["junctions_pruned_count"],
            pruned.len(),
            "{tool}: {result}"
        );
        if tool == "batch_delete" {
            assert_eq!(result["junctions_pruned_uuids"], json!(pruned), "{tool}");
            assert_eq!(result["deleted_item_uuids"], json!(uuids), "{tool}");
        }
        assert_eq!(surviving_wires.len(), wires.len() - uuids.len(), "{tool}");
        assert!(surviving_wires
            .iter()
            .all(|w| !uuids.contains(&w.uuid.as_deref().unwrap())));
        results.push(after);
    }
    assert_eq!(results[0], results[1], "the tools must save the same items");
    (dir, dedicated_path)
}

#[tokio::test]
async fn batch_delete_prunes_a_dot_when_two_cross_arms_go() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    compare_batch_wire_deletes(&handler, &path, &CROSS_ARMS[2..], &[CROSS]).await;
}

async fn delete_beside_short_arm(
    replaced_arm: usize,
    (start, end): Segment,
    direction: &str,
    removed: Segment,
    pruned: &[(f64, f64)],
) {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    let original = parse_sexp(&file(&path)).unwrap();
    call(
        &handler,
        "delete_schematic_wire",
        &path,
        wire_json(CROSS_ARMS[replaced_arm]),
    )
    .await;
    call(
        &handler,
        "connect_to_net",
        &path,
        json!({"pin_x": start.0, "pin_y": start.1, "direction": direction,
               "stub_length": 0.005,
               "net": "SHORT_TIP"}),
    )
    .await;
    // Different names make the connectivity check depend on geometry.
    call(
        &handler,
        "add_schematic_net_label",
        &path,
        json!({"x": 101.6, "y": 50.8, "net": "SHORT_ARM"}),
    )
    .await;
    let stub = (start, end);
    let before = parse_sexp(&file(&path)).unwrap();
    assert_deleted_dots(&original, &before, &[]);
    let wires = extract_wires(&before);
    let short_uuid = wire_uuid(&wires, stub);
    let (_single_dir, single) = dotted_sheet();
    std::fs::copy(&path, &single).unwrap();
    compare_batch_wire_deletes(&handler, &path, &[removed], pruned).await;
    let body = call(
        &handler,
        "delete_schematic_wire",
        &single,
        json!({"uuid": wire_uuid(&wires, removed)}),
    )
    .await;
    let expected_text = if pruned.is_empty() {
        "Wire deleted."
    } else {
        "Wire deleted. Removed 1 orphaned junction(s)."
    };
    assert_eq!(body, expected_text);
    let after = parse_sexp(&file(&path)).unwrap();
    assert_eq!(parse_sexp(&file(&single)).unwrap(), after);
    assert_eq!(wire_uuid(&extract_wires(&after), stub), short_uuid);

    let text = call(
        &handler,
        "get_net_connectivity",
        &path,
        json!({"net": "SHORT_ARM"}),
    )
    .await;
    let net: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut actual = net["wires"]
        .as_array()
        .unwrap()
        .iter()
        .map(|wire| wire["uuid"].as_str().unwrap())
        .collect::<Vec<_>>();
    let mut expected = CROSS_ARMS
        .iter()
        .copied()
        .filter(|&wire| wire != CROSS_ARMS[replaced_arm] && wire != removed)
        .map(|wire| wire_uuid(&wires, wire))
        .collect::<Vec<_>>();
    if pruned.is_empty() {
        expected.push(short_uuid);
    }
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "{net}");

    if !pruned.is_empty() {
        // Move the short wire from near the cross to its saved point.
        // Remove the unrelated nearby dot first: the stub writer would
        // otherwise suppress a new dot as a duplicate.
        let nearby_dot = after
            .find_all("junction")
            .into_iter()
            .find(|dot| parse_at(dot) == Some((114.305, 50.805, 0.0)))
            .unwrap();
        call(
            &handler,
            "batch_delete",
            &path,
            json!({"uuids": [short_uuid, nearby_dot.find_str("uuid").unwrap()]}),
        )
        .await;
        let undotted = parse_sexp(&file(&path)).unwrap();
        call(
            &handler,
            "connect_to_net",
            &path,
            json!({"pin_x": start.0, "pin_y": start.1, "direction": "down",
                   "stub_length": 0.005, "net": "SHORT_ARM"}),
        )
        .await;
        assert_deleted_dots(&parse_sexp(&file(&path)).unwrap(), &undotted, &[CROSS]);
    }
}

#[tokio::test]
async fn wire_delete_keeps_the_dot_beside_a_short_east_arm() {
    delete_beside_short_arm(1, (CROSS, (114.305, 50.8)), "right", CROSS_ARMS[3], &[]).await;
}

#[tokio::test]
async fn wire_delete_keeps_the_dot_beside_a_reversed_short_north_arm() {
    delete_beside_short_arm(2, ((114.3, 50.795), CROSS), "down", CROSS_ARMS[3], &[]).await;
}

#[tokio::test]
async fn wire_delete_prunes_the_dot_near_a_disconnected_short_wire() {
    delete_beside_short_arm(
        2,
        ((114.3, 50.795), (114.3, 50.79)),
        "up",
        CROSS_ARMS[3],
        &[CROSS],
    )
    .await;
}

async fn draw_reversed_short_stub_on_through_wire(split: bool) {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    let seed = parse_sexp(&file(&path)).unwrap();
    let wires = extract_wires(&seed);
    let uuids = CROSS_ARMS
        .iter()
        .map(|&arm| wire_uuid(&wires, arm))
        .chain(
            seed.find_all("junction")
                .into_iter()
                .filter(|dot| {
                    parse_at(dot)
                        .is_some_and(|(x, y, _)| [(114.305, 50.805), CROSS].contains(&(x, y)))
                })
                .map(|dot| dot.find_str("uuid").unwrap()),
        )
        .collect::<Vec<_>>();
    call(&handler, "batch_delete", &path, json!({"uuids": uuids})).await;
    draw(&handler, &path, &[(CROSS_ARMS[0].0, CROSS_ARMS[1].1)]).await;

    let before = parse_sexp(&file(&path)).unwrap();
    call(
        &handler,
        "connect_to_net",
        &path,
        json!({"pin_x": 114.3, "pin_y": 50.795, "direction": "down",
               "stub_length": 0.005, "net": "SHORT_ARM"}),
    )
    .await;
    let drawn = parse_sexp(&file(&path)).unwrap();
    if !split {
        assert_deleted_dots(&drawn, &before, &[CROSS]);
        return;
    }
    let added: Vec<_> = drawn
        .find_all("junction")
        .into_iter()
        .filter(|dot| !before.find_all("junction").contains(dot))
        .map(|dot| dot.find_str("uuid").unwrap())
        .collect();
    if !added.is_empty() {
        call(&handler, "batch_delete", &path, json!({"uuids": added})).await;
    }
    let text = call(
        &handler,
        "split_wire_at_point",
        &path,
        json!({"x": CROSS.0, "y": CROSS.1}),
    )
    .await;
    let split: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(split["junctions_added_count"], 1, "{split}");
    let after = parse_sexp(&file(&path)).unwrap();
    assert_deleted_dots(&after, &before, &[CROSS]);
}

#[tokio::test]
async fn short_stub_dots_the_contact_not_the_free_end() {
    draw_reversed_short_stub_on_through_wire(false).await;
}

#[tokio::test]
async fn splitting_a_through_wire_dots_its_short_arm() {
    draw_reversed_short_stub_on_through_wire(true).await;
}

#[tokio::test]
async fn wire_delete_prunes_the_dot_at_either_end_of_a_diagonal_branch() {
    let handler = served().await;
    for (branch, dot) in [
        (DIAGONAL_BRANCH, DIAGONAL_TEE),
        (((71.12, 43.18), (63.5, 50.8)), (63.5, 50.8)),
    ] {
        let (_dir, path) = dotted_sheet();
        let (_single_dir, single) = dotted_sheet();
        compare_batch_wire_deletes(&handler, &path, &[branch], &[dot]).await;

        let deleted = call(
            &handler,
            "delete_schematic_wire",
            &single,
            wire_json(branch),
        )
        .await;
        assert_eq!(deleted, "Wire deleted. Removed 1 orphaned junction(s).");
        assert_eq!(
            parse_sexp(&file(&single)).unwrap(),
            parse_sexp(&file(&path)).unwrap()
        );
    }
}

#[tokio::test]
async fn wire_delete_leaves_a_nearby_dot_off_the_removed_wire() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    compare_batch_wire_deletes(
        &handler,
        &path,
        &[CROSS_ARMS[2], CROSS_ARMS[3], DIAGONAL_BRANCH],
        &[CROSS, DIAGONAL_TEE],
    )
    .await;
}

#[tokio::test]
async fn wire_delete_keeps_a_dot_on_a_surviving_diagonal_interior() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    compare_batch_wire_deletes(&handler, &path, &[MIXED_BRANCH], &[]).await;
    assert_pin_net(&handler, &path, "R1", "1", "DIAG").await;
}

#[tokio::test]
async fn wire_delete_keeps_a_dot_just_inside_a_surviving_orthogonal_wire() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    let wire_branch = ((38.1, 76.2), (48.26, 66.04));
    let pin_branch = ((63.5, 88.9), (53.34, 78.74));
    compare_batch_wire_deletes(&handler, &path, &[wire_branch, pin_branch], &[]).await;
    assert_pin_net(&handler, &path, "U3", "2", "CLOSE_PINS").await;
}

async fn assert_pin_net(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    reference: &str,
    pin_number: &str,
    net: &str,
) {
    let text = call(
        handler,
        "get_pin_net_name",
        path,
        json!({ "reference": reference, "pin_number": pin_number }),
    )
    .await;
    let pin: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(pin["net"], net, "{pin}");
}

async fn delete_symbol_and_wire(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    reference: &str,
    segment: Segment,
    pruned_dots: &[(f64, f64)],
) {
    let before = parse_sexp(&file(path)).unwrap();
    let wires = extract_wires(&before);
    let wire = wire_uuid(&wires, segment);
    let result = call(
        handler,
        "batch_delete",
        path,
        json!({ "references": [reference], "uuids": [wire] }),
    )
    .await;
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["errors"], json!([]), "{result}");
    assert_eq!(result["deleted_count"], 2, "{result}");
    assert_eq!(result["deleted_item_uuids"], json!([wire]), "{result}");
    let after = parse_sexp(&file(path)).unwrap();
    let actual = assert_deleted_dots(&before, &after, pruned_dots);
    assert_eq!(result["junctions_pruned_uuids"], json!(actual), "{result}");
    assert_eq!(result["junctions_pruned_count"], actual.len(), "{result}");
    assert_eq!(result["junctions_added_count"], 0, "{result}");
    assert_eq!(result["junctions_added_uuids"], json!([]), "{result}");
    assert!(!extract_wires(&after)
        .iter()
        .any(|w| w.uuid.as_deref() == Some(wire)));
    assert!(!extract_symbol_instances(&after)
        .iter()
        .any(|i| i.reference == reference));
}

#[tokio::test]
async fn mixed_delete_keeps_a_dot_on_a_surviving_diagonal_interior() {
    let handler = served().await;
    // A wire candidate and a pin-only candidate both need protection.
    for segment in [MIXED_BRANCH, CROSS_ARMS[2]] {
        let (_dir, path) = dotted_sheet();
        delete_symbol_and_wire(&handler, &path, "U1", segment, &[]).await;
        assert_pin_net(&handler, &path, "R1", "1", "DIAG").await;
    }
}

#[tokio::test]
async fn mixed_delete_prunes_at_the_vacated_pin_but_not_the_nearby_dot() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    let removed = ((88.905, 96.511), (93.985, 96.511));
    assert_pin_net(&handler, &path, "U3", "3", "NEAR_BRANCH").await;
    delete_symbol_and_wire(&handler, &path, "U2", removed, &[VACATED_DOT]).await;
    assert_pin_net(&handler, &path, "U3", "3", "NEAR_BRANCH").await;
}

#[tokio::test]
async fn mixed_delete_does_not_join_an_unmarked_crossing() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    let check_separate = || async {
        let mut ids = Vec::new();
        for net in ["CROSS_H", "CROSS_V"] {
            let text = call(
                &handler,
                "get_net_connectivity",
                &path,
                json!({ "net": net }),
            )
            .await;
            let result: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(result["wires"].as_array().unwrap().len(), 1, "{result}");
            ids.push(result["wires"][0]["uuid"].as_str().unwrap().to_owned());
        }
        assert_ne!(ids[0], ids[1]);
        ids
    };
    let before = check_separate().await;
    delete_symbol_and_wire(&handler, &path, "U4", CROSS_ARMS[2], &[]).await;
    assert_eq!(check_separate().await, before);
}

#[tokio::test]
async fn batch_delete_prunes_a_dot_inside_a_removed_rail() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    let rail = ((81.28, 50.8), (96.52, 50.8));
    compare_batch_wire_deletes(&handler, &path, &[rail], &[(88.9, 50.8)]).await;
}

#[tokio::test]
async fn wire_delete_does_not_prune_dots_inside_a_removed_diagonal() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    compare_batch_wire_deletes(&handler, &path, &[DIAGONAL_RAIL], &[]).await;
}

#[tokio::test]
async fn batch_delete_prunes_a_dot_when_all_its_wires_go() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    compare_batch_wire_deletes(&handler, &path, &CROSS_ARMS, &[CROSS]).await;
}

#[tokio::test]
async fn batch_delete_keeps_needed_and_untouched_dots() {
    let handler = served().await;
    let (_dir, path) = dotted_sheet();
    let (_peer_dir, peer) =
        compare_batch_wire_deletes(&handler, &path, &[CROSS_ARMS[3], MIXED_BRANCH], &[]).await;
    for target in [&path, &peer] {
        assert_pin_net(&handler, target, "R1", "1", "DIAG").await;
    }
}

/// One arm off a cross leaves a T, three exits, and the dot stays.
#[tokio::test]
async fn deleting_an_arm_of_a_cross_keeps_its_dot() {
    let handler = served().await;
    let (_dir, path) = sheet();
    draw(
        &handler,
        &path,
        &[
            ((101.6, 101.6), T),
            (T, (127.0, 101.6)),
            (T, (114.3, 88.9)),
            ((114.3, 114.3), T),
        ],
    )
    .await;

    let text = call(
        &handler,
        "delete_schematic_wire",
        &path,
        json!({ "x1": 114.3, "y1": 114.3, "x2": 114.3, "y2": 101.6 }),
    )
    .await;
    assert_eq!(text, "Wire deleted.");
    assert_dots("the T left", &file(&path), &[T]);
}

/// Two wire ends at a pin tip are three exits. Deleting one leaves a wire
/// ending on the pin, two exits, and the dot goes.
#[tokio::test]
async fn deleting_one_of_two_wires_at_a_pin_tip_prunes_its_dot() {
    let handler = served().await;
    let (_dir, path) = sheet();
    draw(
        &handler,
        &path,
        &[((139.7, 97.79), PIN_1), (PIN_1, (152.4, 88.9))],
    )
    .await;
    assert_dots("two wire ends at the pin", &file(&path), &[PIN_1]);

    let text = call(
        &handler,
        "delete_schematic_wire",
        &path,
        json!({ "x1": 152.4, "y1": 97.79, "x2": 152.4, "y2": 88.9 }),
    )
    .await;
    assert_eq!(text, "Wire deleted. Removed 1 orphaned junction(s).");
    assert_dots("one wire end at the pin", &file(&path), &[]);
}

/// A point a pin leaves is judged too, but only a pin earns a new dot.
/// Three wire ends with no dot and no pin, as a sheet drawn before #897
/// can hold them, are left as they are.
#[test]
fn a_tee_with_no_pin_gets_no_dot_from_the_reconcile() {
    let mut src = SHEET.to_string();
    for ((x1, y1), (x2, y2)) in [((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))] {
        src = insert_wire_with_junctions(src, x1, y1, x2, y2);
    }
    let start = find_block_starts(&src, "junction")[0];
    let (from, to) = find_block_with_leading_whitespace(&src, start).unwrap();
    let undotted = format!("{}{}", &src[..from], &src[to..]);
    assert_dots("the T, its dot taken out", &undotted, &[]);

    let (out, added, pruned) = reconcile_junctions_at(undotted, &[T]);
    assert_eq!((added, pruned), (0, 0));
    assert_dots("after the reconcile", &out, &[]);
}

/// The first dot in `path`'s file taken out, as a sheet drawn before #897
/// can lack it.
fn take_out_the_dot(path: &std::path::Path) {
    let src = file(path);
    let start = find_block_starts(&src, "junction")[0];
    let (from, to) = find_block_with_leading_whitespace(&src, start).unwrap();
    std::fs::write(path, format!("{}{}", &src[..from], &src[to..])).unwrap();
    assert_dots("the dot taken out", &file(path), &[]);
}

/// Two wires in line, one ending mid-span on the other, are two exits, but
/// eeschema joins them there only through the dot. A pin leaving it leaves
/// it as it is.
#[tokio::test]
async fn a_dot_joining_a_collinear_overlap_stays_when_a_pin_leaves() {
    let handler = served().await;
    let (_dir, path) = sheet();
    draw(
        &handler,
        &path,
        &[((101.6, 101.6), (127.0, 101.6)), (T, (139.7, 101.6))],
    )
    .await;
    call(
        &handler,
        "add_junction",
        &path,
        json!({ "x": T.0, "y": T.1 }),
    )
    .await;

    let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
    assert_eq!(counts, (json!(0), json!(0)), "moved onto the overlap");
    let counts = move_r1(&handler, &path, (152.4, 101.6)).await;
    assert_eq!(counts, (json!(0), json!(0)), "moved off it");
    assert_dots("the overlap", &file(&path), &[T]);
}

/// A branch ending mid-span on a wire with no dot is not joined to it, so
/// a pin landing there gets no dot, which would join them.
#[tokio::test]
async fn a_pin_moved_onto_an_undotted_tee_gets_no_dot() {
    let handler = served().await;
    let (_dir, path) = sheet();
    draw(
        &handler,
        &path,
        &[((101.6, 101.6), (127.0, 101.6)), (T, (114.3, 88.9))],
    )
    .await;
    take_out_the_dot(&path);

    let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
    assert_eq!(counts, (json!(0), json!(0)));
    assert_dots("pin 1 on the T", &file(&path), &[]);
}

/// A sheet pin or a bus entry's wire end mid-span on the wire left is
/// three exits, so deleting the branch keeps the dot.
#[tokio::test]
async fn deleting_a_branch_keeps_a_dot_at_a_sheet_pin_or_bus_entry_mid_span() {
    let handler = served().await;
    for (case, (x, y)) in [("sheet pin", SHEET_PIN), ("bus entry", BUS_ENTRY)] {
        let (_dir, path) = sheet();
        draw(
            &handler,
            &path,
            &[((x - 12.7, y), (x + 12.7, y)), ((x, y), (x, y - 12.7))],
        )
        .await;
        assert_dots(case, &file(&path), &[(x, y)]);

        let text = call(
            &handler,
            "delete_schematic_wire",
            &path,
            json!({ "x1": x, "y1": y, "x2": x, "y2": y - 12.7 }),
        )
        .await;
        assert_eq!(text, "Wire deleted.", "{case}");
        assert_dots(case, &file(&path), &[(x, y)]);
    }
}

/// #570: a split dots its point only where it is a T with no dot, and
/// counts the dot it writes. The two halves are two exits, as the wire
/// through the point was. A bare crossing stays apart: the halves end
/// mid-span on the other wire, which a dot would join. A T on a crossing
/// gets its dot, as `add_wire` gives it one.
#[tokio::test]
async fn split_wire_at_point_dots_only_a_point_that_needs_one() {
    let handler = served().await;
    let rail = ((101.6, 101.6), (127.0, 101.6));
    let branch = (T, (114.3, 88.9));
    let crossing = ((114.3, 88.9), (114.3, 114.3));
    let diagonal = (T, (124.46, 91.44));
    let through_pin_1 = ((139.7, 97.79), (165.1, 97.79));
    let cases: [SplitCase; 8] = [
        (
            "mid-span, nothing else there",
            vec![rail],
            false,
            T,
            vec![],
            0,
        ),
        (
            "a T's through wire",
            vec![rail, branch],
            false,
            T,
            vec![T],
            0,
        ),
        (
            "a T with its dot taken out",
            vec![rail, branch],
            true,
            T,
            vec![T],
            1,
        ),
        (
            "a collinear wire ending at the point",
            vec![rail, (T, (139.7, 101.6))],
            false,
            T,
            vec![],
            0,
        ),
        ("a bare crossing", vec![rail, crossing], false, T, vec![], 0),
        (
            "a T on a crossing with its dot taken out",
            vec![rail, crossing, diagonal],
            true,
            T,
            vec![T],
            1,
        ),
        (
            "a wire through pin 1",
            vec![through_pin_1],
            false,
            PIN_1,
            vec![PIN_1],
            0,
        ),
        (
            "a wire through pin 1 with its dot taken out",
            vec![through_pin_1],
            true,
            PIN_1,
            vec![PIN_1],
            1,
        ),
    ];
    for (case, wires, undotted, (x, y), dots, added) in cases {
        let (_dir, path) = sheet();
        draw(&handler, &path, &wires).await;
        if undotted {
            take_out_the_dot(&path);
        }

        let text = call(
            &handler,
            "split_wire_at_point",
            &path,
            json!({ "x": x, "y": y }),
        )
        .await;
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["junctions_added_count"], json!(added), "{case}");
        let after = file(&path);
        assert_dots(case, &after, &dots);
        let split = extract_wires(&parse_sexp(&after).unwrap());
        assert_eq!(split.len(), wires.len() + 1, "{case}");
    }
}
