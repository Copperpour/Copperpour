use crate::tools::sch_wiring::connections::*;
use crate::tools::sch_wiring::tools;
use crate::tools::sch_wiring::wires::*;
use crate::tools::ToolContext;
use copperpour_sexp::parser::parse_sexp;
use serde_json::json;

use crate::router::ToolRouter;
use crate::tools::ServerConfig;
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

/// A schematic with an embedded LM2904-style dual op-amp (unit 1 = pins
/// 1-3, unit 2 = pins 5-7) placed twice: U1 as unit 1, U2 as unit 2.
fn dual_opamp_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let pin = |num: &str, x: f64, y: f64, angle: u32| {
        format!(
            "\t\t\t(pin passive line (at {x} {y} {angle}) (length 2.54)\n\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t(number \"{num}\" (effects (font (size 1.27 1.27))))\n\t\t\t)\n"
        )
    };
    let lib_sym = format!(
        "\t\t(symbol \"Test:OP2\"\n\t\t\t(symbol \"OP2_1_1\"\n{}{}{}\t\t\t)\n\t\t\t(symbol \"OP2_2_1\"\n{}{}{}\t\t\t)\n\t\t)\n",
        pin("1", -7.62, 2.54, 0),
        pin("2", -7.62, -2.54, 0),
        pin("3", 7.62, 0.0, 180),
        pin("5", -7.62, 2.54, 0),
        pin("6", -7.62, -2.54, 0),
        pin("7", 7.62, 0.0, 180),
    );
    let inst = |reference: &str, unit: u32, x: f64, uuid: &str| {
        format!(
            "\t(symbol\n\t\t(lib_id \"Test:OP2\")\n\t\t(at {x} 80 0)\n\t\t(unit {unit})\n\t\t(uuid \"{uuid}\")\n\t\t(property \"Reference\" \"{reference}\"\n\t\t\t(at {x} 75 0)\n\t\t)\n\t)\n"
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dual.kicad_sch");
    std::fs::write(
        &path,
        format!(
            "(kicad_sch\n\t(version 20250610)\n\t(generator \"konnect\")\n\t(uuid \"3af69a4c-1faa-40bd-91dc-c4fc245c4cbd\")\n\t(lib_symbols\n{}\t)\n{}{})\n",
            lib_sym,
            inst("U1", 1, 100.0, "aaaaaaaa-1111-1111-1111-111111111111"),
            inst("U2", 2, 150.0, "bbbbbbbb-2222-2222-2222-222222222222"),
        ),
    )
    .unwrap();
    (dir, path)
}

/// `connect_pins` routes between two pin endpoints that are `f64` sums,
/// `101.6 - 3.81` and `120.65 + 3.81`, through the raw wire and junction
/// formatters. The file must carry them as KiCad writes them (#766).
#[tokio::test]
async fn connect_pins_writes_the_coordinates_kicad_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("written_coordinates_kicad10.kicad_sch");
    std::fs::write(
        &path,
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/written_coordinates_kicad10.kicad_sch"
        ),
    )
    .unwrap();
    let result = handle_connect_pins(
        &json!({
            "schematic": path.display().to_string(),
            "ref1": "R1", "pin1": "1",
            "ref2": "R2", "pin2": "2"
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("(xy 139.7 97.79) (xy 124.46 97.79)"),
        "{after}"
    );
    assert!(
        after.contains("(xy 124.46 97.79) (xy 124.46 96.52)"),
        "{after}"
    );
    // The new wire starts mid-span on the wire from label A, so a dot
    // is added there too.
    assert!(after.contains("(at 139.7 97.79)"), "{after}");
    assert!(!after.contains("97.78999"), "{after}");
    assert!(!after.contains("124.46000"), "{after}");
}

#[tokio::test]
async fn connect_pins_uses_the_instance_unit() {
    let (_d, path) = dual_opamp_schematic();

    // U1 is unit 1: its pins are 1-3. U2 is unit 2: pins 5-7.
    let ok = handle_connect_pins(
        &json!({
            "schematic": path.display().to_string(),
            "ref1": "U1", "pin1": "1",
            "ref2": "U2", "pin2": "5"
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(
        !ok.is_error,
        "unit-owned pins must connect: {:?}",
        ok.content
    );

    // Pin 5 belongs to unit 2 — asking for it on the unit-1 instance must
    // fail instead of wiring to a superimposed phantom position (#35).
    let err = handle_connect_pins(
        &json!({
            "schematic": path.display().to_string(),
            "ref1": "U1", "pin1": "5",
            "ref2": "U2", "pin2": "6"
        }),
        &test_ctx(),
    )
    .await;
    let msg = format!("{:?}", err);
    assert!(
        err.is_err() || err.as_ref().is_ok_and(|r| r.is_error),
        "pin 5 on a unit-1 instance must not resolve: {msg}"
    );
    assert!(
        msg.contains("unit 1"),
        "error should name the instance unit: {msg}"
    );
}

/// U1 has a single pin at (101.6, 76.2) — on the 1.27 grid so add_wire's
/// snapping keeps the new wire exactly through it.
fn single_pin_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pin.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Test:P1\"\n\t\t\t(symbol \"P1_1_1\"\n\t\t\t\t(pin passive line (at 0 0 0) (length 2.54)\n\t\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 101.6 76.2 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\"\n\t\t\t(at 101.6 71.12 0)\n\t\t)\n\t)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n",
    )
    .unwrap();
    (dir, path)
}

/// Drawing a wire across an existing pin mid-segment must auto-insert a
/// junction dot — KiCad connects a mid-wire pin only through a junction.
#[tokio::test]
async fn add_wire_over_pin_inserts_junction() {
    let (_d, path) = single_pin_schematic();
    let result = handle_add_wire(
        &json!({
            "schematic": path.display().to_string(),
            "x1": 96.52, "y1": 76.2, "x2": 106.68, "y2": 76.2
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let after = std::fs::read_to_string(&path).unwrap();
    let tree = copperpour_sexp::parse_sexp(&after).unwrap();
    let juncs = copperpour_sexp::schematic::extract_junctions(&tree);
    assert!(
        juncs
            .iter()
            .any(|&(x, y)| (x - 101.6).abs() < 0.01 && (y - 76.2).abs() < 0.01),
        "junction expected at the mid-wire pin, got {juncs:?}"
    );
}

/// #744: the response echoes the snapped point, and 132 × 1.27 is
/// `167.64000000000001` in `f64`.
#[tokio::test]
async fn add_wire_reports_the_snapped_point_as_kicad_writes_it() {
    let (_d, path) = bare_schematic();
    let result = handle_add_wire(
        &json!({
            "schematic": path.display().to_string(),
            "x1": 101.6, "y1": 167.64, "x2": 111.76, "y2": 167.64
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        body["added_wire"],
        json!({ "x1": 101.6, "y1": 167.64, "x2": 111.76, "y2": 167.64 })
    );
}

// ─── One junction per T, however many wires arrive ─────────────────────

/// An empty sheet: these tests only need somewhere to put wires.
fn bare_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bare.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n",
    )
    .unwrap();
    (dir, path)
}

/// A rail plus three taps hanging off it: each tap makes one T.
fn rail_and_taps() -> (Vec<serde_json::Value>, Vec<(f64, f64)>) {
    let rail = json!({ "x1": 101.6, "y1": 101.6, "x2": 127.0, "y2": 101.6 });
    let taps: Vec<f64> = vec![106.68, 111.76, 116.84];
    let wires = std::iter::once(rail)
        .chain(
            taps.iter()
                .map(|&x| json!({ "x1": x, "y1": 101.6, "x2": x, "y2": 106.68 })),
        )
        .collect();
    (wires, taps.into_iter().map(|x| (x, 101.6)).collect())
}

fn junctions_at(path: &std::path::Path, x: f64, y: f64) -> usize {
    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    copperpour_sexp::schematic::extract_junctions(&tree)
        .iter()
        .filter(|&&(jx, jy)| (jx - x).abs() < 0.01 && (jy - y).abs() < 0.01)
        .count()
}

/// Each call used to re-emit a dot at every T already on the sheet — five
/// wires left five dots stacked on one point.
#[tokio::test]
async fn repeated_add_wire_leaves_one_junction_per_t() {
    let (_d, path) = bare_schematic();
    let (wires, tees) = rail_and_taps();
    for w in &wires {
        let mut args = json!({ "schematic": path.display().to_string() });
        for (k, v) in w.as_object().unwrap() {
            args[k] = v.clone();
        }
        let result = handle_add_wire(&args, &test_ctx()).await.unwrap();
        assert!(!result.is_error, "{:?}", result.content);
    }
    for (x, y) in tees {
        assert_eq!(junctions_at(&path, x, y), 1, "T at ({x}, {y})");
    }
}

/// The same in one batch, where the duplication was quadratic.
#[tokio::test]
async fn batch_add_wire_leaves_one_junction_per_t() {
    let (_d, path) = bare_schematic();
    let (wires, tees) = rail_and_taps();
    let result = handle_batch_add_wire(
        &json!({ "schematic": path.display().to_string(), "wires": wires }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    for (x, y) in tees {
        assert_eq!(junctions_at(&path, x, y), 1, "T at ({x}, {y})");
    }
}

/// Fixture provenance: built with Konnect tools against the stock `Device:R`,
/// then rewritten by `kicad-cli sch upgrade` so the committed text is
/// eeschema's own output — it carries `ki_fp_filters`, `embedded_fonts`,
/// `exclude_from_sim` and full pin geometry that a hand-written sheet does
/// not (CONTRIBUTING.md). One sheet holds every case at a distinct
/// coordinate, so each test also proves the pass leaves the others alone.
///
///   (120.65, 139.7)   R1's pin mid-span on a lone wire, dot earned
///   (120.65, 170.18)  a real T of two wires, dot always justified
///   (190.5,  140.0)   two wires merely crossing, no dot
///   (190.5,  200.66)  R3's pin mid-span but flagged no-connect, no dot
///   (260.35, 140.0)   a bus tee with its dot
const RECONCILE_SCH: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/junction_reconcile.kicad_sch");

fn dots(src: &str) -> Vec<(String, String)> {
    regex_lite_junctions(src)
}

/// Junction coordinates, as written.
fn regex_lite_junctions(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for chunk in src.split("(junction").skip(1) {
        if let Some(at) = chunk.split("(at ").nth(1) {
            if let Some(inner) = at.split(')').next() {
                let mut it = inner.split_whitespace();
                if let (Some(x), Some(y)) = (it.next(), it.next()) {
                    out.push((x.to_string(), y.to_string()));
                }
            }
        }
    }
    out
}

fn has_dot(src: &str, x: &str, y: &str) -> bool {
    dots(src).iter().any(|(a, b)| a == x && b == y)
}

/// R1's pin still sits at (120.65, 139.7), so its dot is justified and must
/// survive being asked about. The pruning case needs the pin to actually
/// leave, which is a move — covered end-to-end in sch_batch against this
/// same fixture.
#[test]
fn reconcile_keeps_a_dot_its_pin_still_justifies() {
    let (out, added, pruned) =
        reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(120.65, 139.7)]);
    assert_eq!((added, pruned), (0, 0), "the pin is still there");
    assert!(has_dot(&out, "120.65", "139.7"));
}

/// A hierarchical sheet pin justifies a dot exactly as a symbol pin does —
/// it is one of the exits the keep rule counts, and nothing else here
/// reaches that. Candidate points come from moved *symbol* pins, so the branch
/// only decides anything when a symbol pin vacates a point a sheet pin also
/// holds: in this fixture R1's pin, `test`'s SHPIN and the dot all sit at
/// (139.7, 190.5) on a wire's interior. Ask about it with R1 gone — the
/// post-move state — and the dot must stay.
///
/// Its own fixture rather than an addition to `junction_reconcile`, so the
/// tests already merged against that sheet keep the inputs they were written
/// for. Built with Konnect tools, then rewritten by `kicad-cli sch upgrade`
/// so the committed text is eeschema's own — including the sheet-pin
/// placement, which KiCad snaps to the sheet border.
#[test]
fn reconcile_keeps_a_dot_a_sheet_pin_still_justifies() {
    const SHEET_PIN_SCH: &str =
        include_str!("../../../../../copperpour-core/tests/fixtures/junction_sheet_pin.kicad_sch");
    let without_r1 = fixture_without_symbol(SHEET_PIN_SCH, "R1");

    let (out, added, pruned) = reconcile_junctions_at(without_r1, &[(139.7, 190.5)]);
    assert_eq!(
        (added, pruned),
        (0, 0),
        "the sheet pin still justifies the dot"
    );
    assert!(
        has_dot(&out, "139.7", "190.5"),
        "the dot must survive: {out}"
    );
}

/// The fixture with one placed symbol removed, so its pins vanish — the
/// post-move state without needing a move.
///
/// Guarded, because a silent failure here would be invisible:
/// `reconcile_junctions_at` returns its input unchanged when the sheet does
/// not parse, which is exactly what a passing sheet-pin test looks like. If
/// this ever stops removing what it should, the assertions below fail loudly
/// instead of the test going quietly green.
fn fixture_without_symbol(src: &str, reference: &str) -> String {
    let needle = format!("(property \"Reference\" \"{reference}\"");
    let at = src.find(&needle).expect("fixture carries that reference");
    let start = src[..at]
        .rfind("(symbol")
        .expect("reference sits inside a symbol");
    let mut depth = 0usize;
    let mut end = start;
    for (i, c) in src[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = start + i + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(end > start, "never closed the symbol block");
    let out = format!("{}{}", &src[..start], &src[end..]);
    assert!(!out.contains(&needle), "the symbol is still there");
    assert_eq!(
        out.matches('(').count(),
        out.matches(')').count(),
        "removal left unbalanced parens, so the sheet would not parse"
    );
    out
}

/// A real T — two wires meeting — is never touched.
#[test]
fn reconcile_keeps_a_real_tee() {
    let (out, added, pruned) =
        reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(120.65, 170.18)]);
    assert_eq!((added, pruned), (0, 0), "a T stays");
    assert!(has_dot(&out, "120.65", "170.18"));
}

/// Two wires that merely CROSS are separate nets in KiCad until a junction
/// says otherwise. A pin landing there must NOT get one: that would merge
/// two nets, the silent connectivity change #120 exists to stop.
#[test]
fn a_pin_landing_on_a_crossing_does_not_merge_the_nets() {
    let before = dots(RECONCILE_SCH).len();
    let (out, added, pruned) = reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(190.5, 140.0)]);
    assert_eq!(
        (added, pruned),
        (0, 0),
        "an ambiguous crossing is left alone"
    );
    assert_eq!(dots(&out).len(), before, "no dot invented at the crossing");
}

/// A no-connect flag is the user saying "this pin stays unconnected" — a
/// move landing it mid-span must not wire it up with a dot.
#[test]
fn reconcile_does_not_add_a_dot_over_a_no_connect() {
    let (out, added, pruned) =
        reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(190.5, 200.66)]);
    assert_eq!((added, pruned), (0, 0), "a no-connect forbids the dot");
    assert!(!has_dot(&out, "190.5", "200.66"));
}

/// The fixture with R1's justified dot removed — the sheet as it would
/// look after that dot was lost, so the ADD branch has real work.
fn fixture_missing_r1s_dot() -> String {
    let src = RECONCILE_SCH;
    let at = src
        .find("(at 120.65 139.7)")
        .expect("fixture carries R1's dot");
    let start = src[..at].rfind("(junction").expect("inside a junction");
    let mut depth = 0usize;
    let mut end = start;
    for (offset, byte) in src[start..].bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    end = start + offset + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let stripped = format!("{}{}", &src[..start], &src[end..]);
    assert!(!has_dot(&stripped, "120.65", "139.7"), "dot removed");
    stripped
}

#[test]
fn placement_harness_prunes_a_dot_when_its_pin_disappears() {
    let after = fixture_without_symbol(RECONCILE_SCH, "R1");
    let (out, added, pruned) = reconcile_junctions_for_placement(RECONCILE_SCH, after);

    assert_eq!((added, pruned), (0, 1));
    assert!(!has_dot(&out, "120.65", "139.7"));
}

#[test]
fn placement_harness_adds_a_dot_when_its_pin_appears() {
    let before = fixture_without_symbol(RECONCILE_SCH, "R1");
    let (out, added, pruned) =
        reconcile_junctions_for_placement(&before, fixture_missing_r1s_dot());

    assert_eq!((added, pruned), (1, 0));
    assert!(has_dot(&out, "120.65", "139.7"));
}

/// The positive half of the reconcile: a pin sitting mid-span on exactly
/// one wire with no dot gets one, and float noise in the candidate
/// coordinate never reaches the file.
#[test]
fn a_pin_left_mid_wire_gets_its_dot_back() {
    let (out, added, pruned) =
        reconcile_junctions_at(fixture_missing_r1s_dot(), &[(120.65, 139.70000000000002)]);
    assert_eq!((added, pruned), (1, 0), "the missing dot comes back");
    assert!(
        has_dot(&out, "120.65", "139.7"),
        "rounded, not 139.70000000000002"
    );
    assert!(
        !out.contains("139.70000000000002"),
        "no float noise in the file"
    );
}

/// Two coincident pin endpoints vacating or landing on one spot hand the
/// reconciler the same candidate twice. The counts must describe what
/// happened to the sheet, not how many times we asked — and the sheet
/// must not gain two identical dots.
#[test]
fn duplicate_candidates_produce_one_dot_and_honest_counts() {
    let (out, added, _pruned) = reconcile_junctions_at(
        fixture_missing_r1s_dot(),
        &[(120.65, 139.7), (120.65, 139.7)],
    );
    assert_eq!(added, 1, "one dot added, however many times we were asked");
    let dots_there = dots(&out)
        .iter()
        .filter(|(x, y)| x == "120.65" && y == "139.7")
        .count();
    assert_eq!(dots_there, 1, "exactly one junction block written");
}

/// A sheet whose pins cannot be resolved is not a sheet with no pins. R1's
/// dot on its lone wire stays, though the count cannot see the pin.
#[test]
fn reconcile_keeps_a_dot_on_a_wire_when_the_pins_cannot_be_resolved() {
    let unresolved = RECONCILE_SCH.replacen(
        r#"(symbol "Device:R""#,
        r#"(symbol "Device:R_unresolved""#,
        1,
    );
    assert!(
        crate::tools::all_pin_endpoints(&parse_sexp(&unresolved).unwrap()).is_empty(),
        "no pin resolves"
    );
    let (out, added, pruned) = reconcile_junctions_at(unresolved, &[(120.65, 139.7)]);
    assert_eq!((added, pruned), (0, 0), "the pin may still be there");
    assert!(has_dot(&out, "120.65", "139.7"));
}

/// A dot on a bus tee is a BUS junction — it joins bus segments, which no
/// wire count can see. Bus points are outside this pass's jurisdiction.
#[test]
fn reconcile_never_touches_a_dot_on_a_bus() {
    let (out, added, pruned) =
        reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(260.35, 140.0)]);
    assert_eq!(
        (added, pruned),
        (0, 0),
        "bus junctions are not ours to judge"
    );
    assert!(has_dot(&out, "260.35", "140"), "the bus tee keeps its dot");
}

/// Regression for #234: a malformed element used to default its missing
/// coordinate to 0 and land a real wire across the sheet, while the
/// single-wire tool refused the same omission.
#[tokio::test]
async fn batch_add_wire_refuses_a_malformed_element_and_writes_nothing() {
    let (_d, path) = bare_schematic();
    let before = std::fs::read_to_string(&path).unwrap();

    let result = handle_batch_add_wire(
        &json!({
            "schematic": path.display().to_string(),
            "wires": [
                { "x1": 150.0, "y1": 150.0, "x2": 160.0, "y2": 150.0 },
                { "x1": 170.0, "y1": 170.0, "y2": 170.0 }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(result.is_error, "{:?}", result.content);
    let msg = format!("{:?}", result.content);
    assert!(
        msg.contains("wires[1].x2"),
        "must name the element and field: {msg}"
    );
    // The valid first element must not have been written either — the
    // batch fails atomically.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

// ─── connect_to_net stub orientation ───────────────────────────────────

async fn connect_to_net(path: &std::path::Path, args: serde_json::Value) -> String {
    let mut full = json!({ "schematic": path.display().to_string() });
    for (k, v) in args.as_object().unwrap() {
        full[k] = v.clone();
    }
    let result = handle_connect_to_net(&full, &test_ctx()).await.unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    std::fs::read_to_string(path).unwrap()
}

/// U1's pins 1 and 2 face west, so the stub must leave westward and its
/// label read right-to-left, clear of the body.
#[tokio::test]
async fn auto_routes_the_stub_away_from_the_symbol_body() {
    let (_d, path) = dual_opamp_schematic();
    let after = connect_to_net(
        &path,
        json!({ "reference": "U1", "pin_number": "1", "net": "IN" }),
    )
    .await;
    // Pin 1 tip is (92.38, 77.46); the stub runs 2.54 mm further west.
    assert!(after.contains("(at 89.84 77.46 180)"), "{after}");
    // An east-facing pin on the same part goes the other way.
    let after = connect_to_net(
        &path,
        json!({ "reference": "U1", "pin_number": "3", "net": "OUT" }),
    )
    .await;
    assert!(after.contains("(at 110.16 80 0)"), "{after}");
}

/// Labels here used to carry no `(effects)` at all, so KiCad centred the
/// text on the anchor — the defect #43 fixed for add_schematic_net_label.
#[tokio::test]
async fn the_label_carries_a_justify_matching_its_rotation() {
    let (_d, path) = dual_opamp_schematic();
    let after = connect_to_net(
        &path,
        json!({ "reference": "U1", "pin_number": "1", "net": "IN" }),
    )
    .await;
    assert!(
        after.contains("(justify right"),
        "a 180° label must be right-justified: {after}"
    );
}

fn written_coordinates_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("written_coordinates_kicad10.kicad_sch");
    std::fs::write(
        &path,
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/written_coordinates_kicad10.kicad_sch"
        ),
    )
    .unwrap();
    (dir, path)
}

/// stub_length 0 puts the label on the pin and writes no wire (#143).
/// KiCad nets R1 pin 2 as `/RST` afterwards; see the fixture README.
#[tokio::test]
async fn a_zero_length_stub_writes_no_wire() {
    let (_d, path) = written_coordinates_schematic();
    let before = std::fs::read_to_string(&path).unwrap();
    let args = json!({ "schematic": path.display().to_string(), "reference": "R1",
                       "pin_number": "2", "net": "RST", "stub_length": 0 });
    let result = handle_connect_to_net(&args, &test_ctx()).await.unwrap();
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    assert!(!result.is_error, "{text}");
    let response: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(response["wire"], serde_json::Value::Null, "{text}");

    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        after.matches("(wire").count(),
        before.matches("(wire").count(),
        "{after}"
    );
    assert!(
        after.contains("(label \"RST\"\n\t\t(at 139.7 105.41 0)"),
        "{after}"
    );
}

/// A negative length would flip the stub; it is refused before any write.
#[tokio::test]
async fn a_negative_stub_length_is_refused() {
    let (_d, path) = written_coordinates_schematic();
    let before = std::fs::read(&path).unwrap();
    let args = json!({ "schematic": path.display().to_string(), "reference": "R1",
                       "pin_number": "2", "net": "RST", "stub_length": -2.54 });
    let result = handle_connect_to_net(&args, &test_ctx()).await.unwrap();
    assert!(result.is_error, "{:?}", result.content);
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    assert!(text.contains("\"kind\":\"invalid_argument\""), "{text}");
    assert!(text.contains("\"field\":\"stub_length\""), "{text}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn schema_refuses_a_negative_stub() {
    let def = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "connect_to_net")
        .unwrap();
    let args = |stub: f64| {
        json!({ "schematic": "s.kicad_sch", "net": "N", "pin_x": 0.0, "pin_y": 0.0,
                "stub_length": stub })
    };
    assert!(def.input_validator.is_valid(&args(0.0)));
    assert!(def.input_validator.is_valid(&args(2.54)));
    assert!(!def.input_validator.is_valid(&args(-1.0)));
}

/// An explicit direction still wins over the derived one.
#[tokio::test]
async fn an_explicit_direction_overrides_the_derived_one() {
    let (_d, path) = dual_opamp_schematic();
    let after = connect_to_net(
        &path,
        json!({ "reference": "U1", "pin_number": "1", "net": "IN",
                "direction": "right" }),
    )
    .await;
    assert!(after.contains("(at 94.92 77.46 0)"), "{after}");
}

/// A vertical stub keeps its text horizontal: of 2562 wire-anchored labels
/// in the KiCad demos, only ~1% are rotated 90 or 270.
#[tokio::test]
async fn a_vertical_stub_keeps_its_label_horizontal() {
    let (_d, path) = dual_opamp_schematic();
    let after = connect_to_net(
        &path,
        json!({ "reference": "U1", "pin_number": "1", "net": "IN",
                "direction": "down" }),
    )
    .await;
    assert!(after.contains("(at 92.38 80 0)"), "{after}");
}

/// Coordinates still work, and a bare point falls back to the old default.
#[tokio::test]
async fn coordinates_still_work_and_a_bare_point_goes_right() {
    let (_d, path) = dual_opamp_schematic();
    let after = connect_to_net(
        &path,
        json!({ "pin_x": 50.0, "pin_y": 50.0, "net": "FREE" }),
    )
    .await;
    assert!(after.contains("(at 52.54 50 0)"), "{after}");
}

/// [`single_pin_schematic`] with a second part butted onto U1's pin: both
/// tips sit at (101.6, 76.2) and face opposite ways.
fn butted_pins_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let (dir, path) = single_pin_schematic();
    let content = std::fs::read_to_string(&path).unwrap();
    let u2 = "\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 101.6 76.2 180)\n\t\t(unit 1)\n\t\t(uuid \"u2\")\n\t\t(property \"Reference\" \"U2\"\n\t\t\t(at 101.6 71.12 0)\n\t\t)\n\t)\n";
    let at = content.find("\t(sheet_instances").unwrap();
    std::fs::write(&path, format!("{}{u2}{}", &content[..at], &content[at..])).unwrap();
    (dir, path)
}

/// Naming a pin carries its own direction. Deriving one from a coordinate
/// cannot: two pins share this point and disagree about which way is out,
/// so that path has to fall back to "right".
#[tokio::test]
async fn a_named_pin_outranks_the_coordinate_lookup_where_pins_stack() {
    let (_d, path) = butted_pins_schematic();
    let after = connect_to_net(
        &path,
        json!({ "reference": "U1", "pin_number": "1", "net": "SHARED" }),
    )
    .await;
    assert!(after.contains("(at 99.06 76.2 180)"), "{after}");

    let (_d, path) = butted_pins_schematic();
    let after = connect_to_net(
        &path,
        json!({ "pin_x": 101.6, "pin_y": 76.2, "net": "SHARED" }),
    )
    .await;
    assert!(after.contains("(at 104.14 76.2 0)"), "{after}");
}

/// [`dual_opamp_schematic`] with both units placed under one reference.
/// KiCad gives every unit its own `(symbol …)` node sharing the Reference
/// property — 26 of the KiCad 10 demo schematics do this.
fn multi_unit_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let (dir, path) = dual_opamp_schematic();
    let content = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"U2\"", "\"U1\"");
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

/// Pin 5 belongs to unit 2, so resolving it means searching every unit
/// placed under the reference. Stopping at the first would make an
/// op-amp's power pins unreachable by name.
#[tokio::test]
async fn a_pin_on_another_unit_of_the_same_reference_resolves() {
    let (_d, path) = multi_unit_schematic();
    let after = connect_to_net(
        &path,
        json!({ "reference": "U1", "pin_number": "5", "net": "PWR" }),
    )
    .await;
    // Unit 2 sits at x=150, putting pin 5's tip at (142.38, 77.46).
    assert!(after.contains("(at 139.84 77.46 180)"), "{after}");
}

/// A pin on no placed unit still fails, and the error names every unit
/// that was searched rather than only the first.
#[tokio::test]
async fn a_pin_on_no_placed_unit_names_the_units_searched() {
    let (_d, path) = multi_unit_schematic();
    let result = handle_connect_to_net(
        &json!({ "schematic": path.display().to_string(),
                 "reference": "U1", "pin_number": "99", "net": "NOPE" }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error, "{:?}", result.content);
    let text = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    };
    assert!(text.contains("units 1, 2"), "{text}");
}

#[tokio::test]
async fn naming_only_half_a_pin_is_an_error() {
    let (_d, path) = dual_opamp_schematic();
    let result = handle_connect_to_net(
        &json!({ "schematic": path.display().to_string(),
                 "reference": "U1", "net": "IN" }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error, "{:?}", result.content);
}
