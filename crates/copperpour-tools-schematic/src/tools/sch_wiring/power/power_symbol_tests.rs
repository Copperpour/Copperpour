use crate::tools::sch_wiring::power::*;
use crate::tools::sch_wiring::test_support::{handler, serve};
use copperpour_schematic_editor as cse;
use serde_json::json;

use copperpour_tool_api::test_support::test_ctx;

#[tokio::test]
async fn add_power_symbol_places_hidden_reference_near_the_symbol() {
    // Pre-seed lib_symbols so ensure_lib_symbol succeeds without a KiCad install.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("power.kicad_sch");
    std::fs::write(
        &path,
        // Anchors copied from KiCad 10's power.kicad_sym: GND points down,
        // so both fields anchor below the origin in Y-up library space.
        "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0) (hide yes))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n    )\n  )\n)\n",
    )
    .unwrap();

    let result = handle_add_power_symbol(
        &json!({
            "schematic": path.display().to_string(),
            "power_net": "GND",
            // On the 1.27 mm grid (79 x 1.27, 63 x 1.27), so the anchor
            // offsets asserted below are not mixed with the snap (#662).
            "x": 100.33,
            "y": 80.01
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let after = std::fs::read_to_string(&path).unwrap();
    let sch = cse::Schematic::load(&path).unwrap();
    let sym = sch
        .symbols
        .iter()
        .find(|s| s.reference() == Some("#PWR01"))
        .expect("power symbol instance");
    let ref_prop = sym
        .properties
        .iter()
        .find(|p| p.name == "Reference")
        .unwrap();
    let ref_sexp = cse::sexp::writer::write(&ref_prop.to_sexp());
    assert!(
        ref_sexp.contains("(at 100.33") && ref_sexp.contains("86.36"),
        "Reference must sit at the library's anchor near the symbol, not \
         sheet origin: {ref_sexp}"
    );
    let hide_at = ref_sexp
        .find("(hide yes)")
        .expect("KiCad 10 property-level hide");
    let effects_at = ref_sexp.find("(effects").expect("effects");
    assert!(
        hide_at < effects_at,
        "hide must be a property sibling before effects (not inside effects): {ref_sexp}"
    );
    let val_prop = sym.properties.iter().find(|p| p.name == "Value").unwrap();
    let val_sexp = cse::sexp::writer::write(&val_prop.to_sexp());
    assert!(
        val_sexp.contains("(at 100.33") && val_sexp.contains("83.82"),
        "Value must sit near the symbol: {val_sexp}"
    );
    assert!(
        !val_sexp.contains("hide"),
        "Value must stay visible on power symbols: {val_sexp}"
    );
    assert!(
        !after.contains("(property \"Reference\" \"#PWR01\")\n"),
        "must not write a bare Reference with no (at)"
    );
}

#[tokio::test]
async fn add_power_symbol_copies_library_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("power-metadata.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n      (property \"Footprint\" \"Test:Power_Point\" (at 0 0 0))\n      (property \"Datasheet\" \"https://example.com/gnd.pdf\" (at 0 0 0))\n      (property \"Description\" \"Ground power symbol\" (at 0 0 0))\n    )\n  )\n)\n",
    )
    .unwrap();

    let result = handle_add_power_symbol(
        &json!({
            "schematic": path.display().to_string(),
            "power_net": "GND",
            "x": 100.0,
            "y": 80.0
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let sch = cse::Schematic::load(&path).unwrap();
    let sym = sch
        .symbols
        .iter()
        .find(|s| s.reference() == Some("#PWR01"))
        .expect("power symbol instance");
    assert_eq!(
        sym.footprint(),
        Some("Test:Power_Point"),
        "power-symbol placement must not discard a library footprint"
    );
    assert_eq!(
        sym.properties
            .iter()
            .find(|p| p.name == "Datasheet")
            .map(|p| p.value.as_str()),
        Some("https://example.com/gnd.pdf")
    );
    assert_eq!(
        sym.properties
            .iter()
            .find(|p| p.name == "Description")
            .map(|p| p.value.as_str()),
        Some("Ground power symbol")
    );
}

#[tokio::test]
async fn add_power_symbol_copies_legacy_hidden_value_from_library() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("power-legacy-hidden-value.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0) (hide yes))\n      (property \"Value\" \"GND\" (at 0 -3.81 0) (effects (font (size 1.27 1.27)) hide))\n    )\n  )\n)\n",
    )
    .unwrap();

    let result = handle_add_power_symbol(
        &json!({
            "schematic": path.display().to_string(),
            "power_net": "GND",
            "x": 100.0,
            "y": 80.0
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let sch = cse::Schematic::load(&path).unwrap();
    let sym = sch
        .symbols
        .iter()
        .find(|s| s.reference() == Some("#PWR01"))
        .expect("power symbol instance");
    let value = cse::sexp::writer::write(
        &sym.properties
            .iter()
            .find(|property| property.name == "Value")
            .unwrap()
            .to_sexp(),
    );
    assert!(
        value.contains("(hide yes)"),
        "add_power_symbol must copy a hidden Value from a KiCad 6/7 library: {value}"
    );
}

/// An up-pointing rail anchors its Value *above* the graphic, where a
/// fixed +3.81 offset used to put it below (#101). VCC's library anchor is
/// (0, +3.556) in Y-up space, so the sheet coordinate is y − 3.556.
#[tokio::test]
async fn up_pointing_power_symbol_puts_value_above_the_graphic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vcc.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:VCC\"\n      (property \"Reference\" \"#PWR\" (at 0 -3.81 0))\n      (property \"Value\" \"VCC\" (at 0 3.556 0))\n    )\n  )\n)\n",
    )
    .unwrap();

    let result = handle_add_power_symbol(
        &json!({
            "schematic": path.display().to_string(),
            "power_net": "VCC",
            // On the 1.27 mm grid (79 x 1.27, 63 x 1.27), so the anchor
            // offsets asserted below are not mixed with the snap (#662).
            "x": 100.33,
            "y": 80.01
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let sch = cse::Schematic::load(&path).unwrap();
    let sym = sch
        .symbols
        .iter()
        .find(|s| s.reference() == Some("#PWR01"))
        .expect("power symbol instance");
    let val_prop = sym.properties.iter().find(|p| p.name == "Value").unwrap();
    let val_sexp = cse::sexp::writer::write(&val_prop.to_sexp());
    assert!(
        val_sexp.contains("76.454"),
        "VCC's Value belongs above the symbol at y-3.556, not below: {val_sexp}"
    );
}

/// Numbering by count re-issued a designator that was still on the sheet:
/// delete `#PWR02` of three and the next add produced a second `#PWR03`.
#[tokio::test]
async fn add_power_symbol_fills_a_freed_number_instead_of_duplicating() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gnd.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n    )\n  )\n)\n",
    )
    .unwrap();

    let add = |x: f64| {
        let args = json!({
            "schematic": path.display().to_string(),
            "power_net": "GND",
            "x": x,
            "y": 80.0
        });
        async move {
            let result = handle_add_power_symbol(&args, &test_ctx()).await.unwrap();
            assert!(!result.is_error, "{result:?}");
        }
    };
    add(100.0).await;
    add(110.0).await;
    add(120.0).await;

    let mut sch = cse::Schematic::load(&path).unwrap();
    sch.symbols.retain(|s| s.reference() != Some("#PWR02"));
    sch.overwrite().unwrap();

    add(130.0).await;

    let sch = cse::Schematic::load(&path).unwrap();
    let mut refs: Vec<&str> = sch.symbols.iter().filter_map(|s| s.reference()).collect();
    refs.sort_unstable();
    assert_eq!(
        refs,
        ["#PWR01", "#PWR02", "#PWR03"],
        "the freed number belongs to the new symbol, and nothing may repeat"
    );
}

/// KiCad's `ecc83-pp` demo as eeschema saved it. Its power symbols are
/// numbered `#PWR01`-`#PWR04`, `#PWR06`, `#PWR08` and `#PWR09`.
const ECC83: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch");

/// A copy of the ecc83 sheet. It draws ground from its own `ecc83-pp:GND`,
/// which a `GND` placement takes without a KiCad install (#854).
fn ecc83_sheet(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("ecc83-pp.kicad_sch");
    std::fs::write(&path, ECC83).unwrap();
    path
}

/// The placed symbol with `uuid` in the saved file: its library symbol and
/// Value.
fn saved_lib_id_and_value(path: &std::path::Path, uuid: &str) -> (String, String) {
    let sch = cse::Schematic::load(path).unwrap();
    let symbol = sch.symbols.iter().find(|s| s.uuid == uuid).unwrap();
    let value = symbol
        .properties
        .iter()
        .find(|p| p.name == "Value")
        .unwrap();
    (symbol.lib_id.clone(), value.value.clone())
}

#[tokio::test]
async fn default_selection_does_not_swap_a_flag_and_a_rail() {
    let dir = lay_out(&[(
        "single_pin_nets.kicad_sch",
        include_str!("../../../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch"),
    )]);
    let path = dir.path().join("single_pin_nets.kicad_sch");
    let handler = handler().await;
    for (reference, value) in [("#PWR001", "PWR_FLAG"), ("#FLG01", "VCC")] {
        let edited = serve(
            &handler,
            "edit_schematic_component",
            &path,
            json!({"reference": reference, "value": value}),
        )
        .await;
        assert_eq!(edited["is_error"], false, "{edited}");
    }

    for (power_net, lib_id) in [("PWR_FLAG", "power:PWR_FLAG"), ("VCC", "power:VCC")] {
        let placed = serve(
            &handler,
            "add_power_symbol",
            &path,
            json!({"power_net": power_net, "x": 25.4, "y": 25.4}),
        )
        .await;
        assert_eq!(placed["is_error"], false, "{placed}");
        assert_eq!(placed["lib_id_source"], "default", "{placed}");
        assert_eq!(
            saved_lib_id_and_value(&path, placed["uuid"].as_str().unwrap()),
            (lib_id.to_owned(), power_net.to_owned())
        );
    }
}

/// With no `lib_id`, a `GND` or `PWR_FLAG` symbol comes from the library the
/// sheet's own power symbols of that Value use, not from KiCad's stock
/// `power` library. The sheet's `PWR_FLAG` comes first in the file, and its
/// connector valued `POWER` is no power symbol, so it lends nothing.
#[tokio::test]
async fn a_power_net_already_on_the_sheet_lends_its_library_symbol() {
    let dir = tempfile::tempdir().unwrap();
    let path = ecc83_sheet(dir.path());
    let handler = handler().await;
    for (power_net, lib_id) in [("GND", "ecc83-pp:GND"), ("PWR_FLAG", "ecc83-pp:PWR_FLAG")] {
        let placed = serve(
            &handler,
            "add_power_symbol",
            &path,
            json!({"power_net": power_net, "x": 25.4, "y": 25.4}),
        )
        .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        assert_eq!(placed["lib_id_source"], "existing_symbol", "{placed}");
        let uuid = placed["uuid"].as_str().unwrap();
        assert_eq!(
            saved_lib_id_and_value(&path, uuid),
            (lib_id.to_string(), power_net.to_string())
        );
    }
    let before = std::fs::read_to_string(&path).unwrap();
    let refused = serve(
        &handler,
        "add_power_symbol",
        &path,
        json!({"power_net": "POWER", "x": 25.4, "y": 25.4}),
    )
    .await;
    assert_eq!(refused["is_error"], json!(true), "{refused}");
    assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .starts_with("Could not resolve or prepare library symbol 'power:POWER'"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

/// The sheet's only `VCC` symbol is drawn from a sheet-local copy
/// (`lib_name` `VCC_1`, global) of `power:VCC`, whose own definition is
/// local. Its `lib_id` would name that other definition, so it lends
/// nothing and the reply says the stock default was used.
#[tokio::test]
async fn a_symbol_drawn_from_a_sheet_local_copy_lends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("ERC_same_name_local_global_power_port.kicad_sch");
    std::fs::write(
        &path,
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/power_driver_priority_kicad10/passive_alternate/ERC_same_name_local_global_power_port.kicad_sch"
        ),
    )
    .unwrap();
    let placed = serve(
        &handler().await,
        "add_power_symbol",
        &path,
        json!({"power_net": "VCC", "x": 25.4, "y": 25.4}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    assert_eq!(placed["lib_id_source"], "default", "{placed}");
    let uuid = placed["uuid"].as_str().unwrap();
    assert_eq!(
        saved_lib_id_and_value(&path, uuid),
        ("power:VCC".to_string(), "VCC".to_string())
    );
}

/// A given `lib_id` names the symbol and `power_net` its Value, so a rail
/// with a name no library symbol has is drawn with one that exists.
#[tokio::test]
async fn a_given_lib_id_is_placed_with_power_net_as_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = ecc83_sheet(dir.path());
    let placed = serve(
        &handler().await,
        "add_power_symbol",
        &path,
        json!({"power_net": "GND_ISO", "lib_id": "ecc83-pp:GND", "x": 25.4, "y": 25.4}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    assert_eq!(placed["lib_id_source"], "argument", "{placed}");
    let uuid = placed["uuid"].as_str().unwrap();
    assert_eq!(
        saved_lib_id_and_value(&path, uuid),
        ("ecc83-pp:GND".to_string(), "GND_ISO".to_string())
    );
}

async fn add_gnd(path: &std::path::Path, x: f64) -> serde_json::Value {
    add_power(path, "GND", x).await
}

async fn add_power(path: &std::path::Path, power_net: &str, x: f64) -> serde_json::Value {
    let result = handle_add_power_symbol(
        &json!({
            "schematic": path.display().to_string(),
            "power_net": power_net,
            "x": x,
            "y": 25.4
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");
    match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
        other => panic!("expected a JSON text response, got {other:?}"),
    }
}

/// Both places a designator lives in a schematic: the `Reference`
/// property and the `(reference …)` of each instance record.
fn designator_spellings(content: &str, designator: &str) -> (usize, usize) {
    (
        content
            .matches(&format!("(property \"Reference\" \"{designator}\""))
            .count(),
        content
            .matches(&format!("(reference \"{designator}\")"))
            .count(),
    )
}

/// A symbol added to a sheet eeschema numbered continues eeschema's
/// series in eeschema's spelling. The sheet has 1-4, 6, 8 and 9, so the
/// free numbers are 5, 7 and then 10: `{:03}` spelled those `#PWR005`,
/// `#PWR007` and `#PWR010` beside neighbours named `#PWR04` and `#PWR06`
/// (#583).
#[tokio::test]
async fn a_sheet_eeschema_numbered_is_continued_in_eeschemas_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let path = ecc83_sheet(dir.path());

    let mut reported = Vec::new();
    for x in [25.4, 38.1, 50.8] {
        let response = add_gnd(&path, x).await;
        reported.push(response["reference"].as_str().unwrap().to_string());
    }
    assert_eq!(reported, ["#PWR05", "#PWR07", "#PWR010"]);

    let after = std::fs::read_to_string(&path).unwrap();
    for designator in &reported {
        assert_eq!(
            designator_spellings(&after, designator),
            (1, 1),
            "{designator} is written once as the property and once in the instance record"
        );
    }
    for stale in ["#PWR005", "#PWR007"] {
        assert_eq!(designator_spellings(&after, stale), (0, 0), "{stale}");
    }
    for untouched in [
        "#PWR01", "#PWR02", "#PWR03", "#PWR04", "#PWR06", "#PWR08", "#PWR09",
    ] {
        assert_eq!(
            designator_spellings(&after, untouched),
            designator_spellings(ECC83, untouched),
            "{untouched} is eeschema's and stays as eeschema wrote it"
        );
    }
}

/// #583 through the served boundary: `tools/call` on the eeschema-numbered
/// sheet reports eeschema's spelling, and the committed file carries the
/// designator the response reported, in both places it lives.
#[tokio::test]
async fn the_served_dispatch_reports_the_spelling_it_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let path = ecc83_sheet(dir.path());
    let placed = serve(
        &handler().await,
        "add_power_symbol",
        &path,
        json!({"power_net": "GND", "x": 25.4, "y": 25.4}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    assert_eq!(placed["reference"], "#PWR05", "{placed}");

    let committed = cse::Schematic::load(&path).unwrap();
    let symbol = committed
        .symbols
        .iter()
        .find(|symbol| Some(symbol.uuid.as_str()) == placed["uuid"].as_str())
        .expect("the placed symbol is in the committed file");
    assert_eq!(symbol.reference(), placed["reference"].as_str());
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(designator_spellings(&after, "#PWR05"), (1, 1));
}

/// A schematic holding one power symbol per designator, as text. Each
/// symbol records its instance under `project`, which the placement
/// preflight holds to the name of the file it is written to.
fn sheet_with_power_symbols(project: &str, designators: &[String]) -> String {
    let mut sheet = String::from(
        "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n    )\n  )\n",
    );
    for (index, designator) in designators.iter().enumerate() {
        sheet.push_str(&format!(
            "  (symbol\n    (lib_id \"power:GND\")\n    (at {x} 50.8 0)\n    (unit 1)\n    (uuid \"00000000-0000-0000-0000-{index:012}\")\n    (property \"Reference\" \"{designator}\" (at {x} 57.15 0))\n    (property \"Value\" \"GND\" (at {x} 54.61 0))\n    (instances (project \"{project}\" (path \"/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\" (reference \"{designator}\") (unit 1))))\n  )\n",
            x = 25.4 + 2.54 * index as f64,
        ));
    }
    sheet.push_str(")\n");
    sheet
}

/// Past ninety-nine the `0` stays: eeschema writes `#PWR0100`, where
/// `{:03}` wrote `#PWR100`.
#[tokio::test]
async fn the_hundredth_power_symbol_keeps_the_zero() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hundred.kicad_sch");
    let used: Vec<String> = (1..=99).map(|n| format!("#PWR0{n}")).collect();
    std::fs::write(&path, sheet_with_power_symbols("hundred", &used)).unwrap();

    let response = add_gnd(&path, 25.4).await;
    assert_eq!(response["reference"], "#PWR0100");
    let sch = cse::Schematic::load(&path).unwrap();
    assert!(
        sch.symbols
            .iter()
            .any(|s| s.reference() == Some("#PWR0100")),
        "the committed file carries eeschema's spelling"
    );
    assert!(
        !sch.symbols.iter().any(|s| s.reference() == Some("#PWR100")),
        "and not the old one"
    );
}

/// A sheet that already holds an older writer's `#PWR001` and `#PWR002`
/// counts them as 1 and 2, hands out 3 in the new spelling, and leaves
/// the older two alone: re-spelling what is already in a file belongs
/// to `annotate_schematic`, not to placing a symbol.
#[tokio::test]
async fn older_spellings_on_the_sheet_are_counted_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.kicad_sch");
    let used = vec!["#PWR001".to_string(), "#PWR002".to_string()];
    std::fs::write(&path, sheet_with_power_symbols("mixed", &used)).unwrap();

    let response = add_gnd(&path, 25.4).await;
    assert_eq!(response["reference"], "#PWR03");
    let sch = cse::Schematic::load(&path).unwrap();
    let mut refs: Vec<&str> = sch.symbols.iter().filter_map(|s| s.reference()).collect();
    refs.sort_unstable();
    assert_eq!(refs, ["#PWR001", "#PWR002", "#PWR03"]);
}

// ─── #PWR numbered across the hierarchy ────────────────────────────────
//
// On the KiCad-saved `annotate_nested_hierarchy` project (see its README):
// `#PWR01`..`#PWR016` are held across its three files, `bank` is placed
// twice and `cell` four times, and the pages differ from the walk and from
// the path strings.

const NESTED_PRO: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"
);
const NESTED_ROOT: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
);
const NESTED_BANK: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"
);
const NESTED_CELL: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"
);

/// The instance paths of `cell.kicad_sch` in page order: under `south`
/// (page 2) `east` (3) and `west` (4), under `north` (page 10) `west` (11)
/// and `east` (12).
const CELL_PATHS_BY_PAGE: [&str; 4] = [
    "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff/380650f1-fcab-4acf-8bbe-d7c7771fd834",
    "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff/69a89bb1-464e-4f4e-948b-24cc8540975b",
    "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548/69a89bb1-464e-4f4e-948b-24cc8540975b",
    "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548/380650f1-fcab-4acf-8bbe-d7c7771fd834",
];

/// Lay fixture files out in a fresh directory: the contents are the
/// KiCad-saved fixture files, nothing is composed here.
fn lay_out(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in files {
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    dir
}

fn nested_project() -> tempfile::TempDir {
    lay_out(&[
        ("nested_pages.kicad_pro", NESTED_PRO),
        ("nested_pages.kicad_sch", NESTED_ROOT),
        ("bank.kicad_sch", NESTED_BANK),
        ("cell.kicad_sch", NESTED_CELL),
    ])
}

/// The placed symbol with `uuid`: its `Reference` property and its
/// instance records as (path, reference), sorted by path.
fn property_and_records(path: &std::path::Path, uuid: &str) -> (String, Vec<(String, String)>) {
    let sch = cse::Schematic::load(path).unwrap();
    let symbol = sch.symbols.iter().find(|s| s.uuid == uuid).unwrap();
    let mut records: Vec<(String, String)> = symbol
        .instances()
        .into_iter()
        .map(|i| (i.path.unwrap(), i.reference.unwrap()))
        .collect();
    records.sort();
    (symbol.reference().unwrap().to_string(), records)
}

/// The expected records of one symbol: `prefix` numbered `first`,
/// `first + 1`, ... on `CELL_PATHS_BY_PAGE`, sorted by path.
fn cell_records(prefix: &str, first: u32) -> Vec<(String, String)> {
    let mut records: Vec<(String, String)> = CELL_PATHS_BY_PAGE
        .iter()
        .zip(first..)
        .map(|(path, number)| (path.to_string(), format!("{prefix}0{number}")))
        .collect();
    records.sort();
    records
}

#[tokio::test]
async fn a_sheet_placed_four_times_is_numbered_across_the_hierarchy_in_page_order() {
    let dir = nested_project();
    let cell = dir.path().join("cell.kicad_sch");
    let placed = serve(
        &handler().await,
        "add_power_symbol",
        &cell,
        json!({"power_net": "+3V3", "x": 25.4, "y": 25.4}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    // `#PWR01`..`#PWR016` are held, on this sheet and on the others, so the
    // lowest free are 17..20, handed out in page order. The property is
    // the file's first instance in page order, as `property_after` sets it.
    let (property, records) = property_and_records(&cell, placed["uuid"].as_str().unwrap());
    assert_eq!(records, cell_records("#PWR", 17));
    assert_eq!(property, "#PWR017");
    assert_eq!(placed["reference"], json!("#PWR017"), "{placed}");
    // The other two files were read, none was unreadable.
    assert_eq!(
        placed["other_sheets_consulted"].as_array().map(Vec::len),
        Some(2),
        "{placed}"
    );
    assert_eq!(placed["other_sheets_unreadable"], json!([]), "{placed}");
}

#[tokio::test]
async fn a_batch_numbers_each_symbol_after_the_previous_one() {
    let dir = nested_project();
    let cell = dir.path().join("cell.kicad_sch");
    let body = serve(
        &handler().await,
        "batch_add_power_symbol",
        &cell,
        json!({
            "power_net": "+3V3",
            "max_gap": 10,
            "pins": [
                {"reference": "R6", "pin_number": "1"},
                {"reference": "R7", "pin_number": "1"},
            ],
        }),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    assert_eq!(body["lib_id_source"], "existing_symbol", "{body}");
    let groups = body["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{body}");
    // The first symbol takes 17..20, the second 21..24, each in page order.
    for (group, first) in groups.iter().zip([17, 21]) {
        let uuid = group["symbol"]["uuid"].as_str().unwrap();
        let (property, records) = property_and_records(&cell, uuid);
        assert_eq!(records, cell_records("#PWR", first), "{body}");
        assert_eq!(property, format!("#PWR0{first}"));
    }
    assert_eq!(body["other_sheets_unreadable"], json!([]), "{body}");
}

/// `batch_add_power_symbol` places a given `lib_id` with `power_net` as the
/// Value of every symbol.
#[tokio::test]
async fn a_batch_places_a_given_lib_id_with_power_net_as_its_value() {
    let dir = nested_project();
    let cell = dir.path().join("cell.kicad_sch");
    let body = serve(
        &handler().await,
        "batch_add_power_symbol",
        &cell,
        json!({
            "power_net": "+3V3_AUX",
            "lib_id": "power:+3V3",
            "pins": [
                {"reference": "R6", "pin_number": "1"},
                {"reference": "R7", "pin_number": "1"},
            ],
        }),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    assert_eq!(body["lib_id_source"], "argument", "{body}");
    let groups = body["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{body}");
    for group in groups {
        let uuid = group["symbol"]["uuid"].as_str().unwrap();
        assert_eq!(
            saved_lib_id_and_value(&cell, uuid),
            ("power:+3V3".to_string(), "+3V3_AUX".to_string())
        );
        assert_eq!(group["symbol"]["lib_id"], "power:+3V3", "{body}");
    }
}

#[tokio::test]
async fn an_unreadable_sheet_is_named_in_the_reply() {
    // `cell.kicad_sch` is gone: its numbers cannot be seen, and the page
    // order of the hierarchy cannot be loaded.
    let dir = lay_out(&[
        ("nested_pages.kicad_pro", NESTED_PRO),
        ("nested_pages.kicad_sch", NESTED_ROOT),
        ("bank.kicad_sch", NESTED_BANK),
    ]);
    let bank = dir.path().join("bank.kicad_sch");
    let placed = serve(
        &handler().await,
        "add_power_symbol",
        &bank,
        json!({"power_net": "+3V3", "x": 25.4, "y": 25.4}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    let unreadable: Vec<&str> = placed["other_sheets_unreadable"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|file| file.as_str())
        .collect();
    assert_eq!(unreadable.len(), 1, "{placed}");
    assert!(unreadable[0].ends_with("cell.kicad_sch"), "{placed}");
}

#[tokio::test]
async fn a_sheet_no_project_owns_is_numbered_against_itself() {
    // The root alone, with no project file: nothing proves that it owns
    // the sheets beside it, and `bank.kicad_sch` holds #PWR03. The root
    // holds #PWR01 and #PWR02.
    let dir = lay_out(&[
        ("nested_pages.kicad_sch", NESTED_ROOT),
        ("bank.kicad_sch", NESTED_BANK),
        ("cell.kicad_sch", NESTED_CELL),
    ]);
    let root = dir.path().join("nested_pages.kicad_sch");
    let placed = serve(
        &handler().await,
        "add_power_symbol",
        &root,
        json!({"power_net": "+3V3", "x": 25.4, "y": 25.4}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    assert_eq!(placed["reference"], json!("#PWR03"), "{placed}");
    assert_eq!(placed["other_sheets_consulted"], json!([]), "{placed}");
}

// ─── Each library prefix is its own series (#110) ──────────────────────
//
// `stock_reference_prefix_libraries` resolves `power:PWR_FLAG` to KiCad's
// own definition, whose `Reference` is `#FLG`; nothing here embeds it
// beforehand. The tests hold its env guard across awaits on purpose; see
// the note on `sch_components::tests`.

/// The issue's reproduction, `PWR_FLAG` then `GND` on a fresh sheet,
/// carried on. The flag takes the library's `#FLG` and its own numbers,
/// so the first `GND` is still `#PWR01`; the two flags after it continue
/// from the flag on the sheet, not from the `GND`.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn pwr_flag_takes_the_librarys_flg_in_a_series_of_its_own() {
    let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
    let path = dir.path().join("flags.kicad_sch");
    std::fs::write(&path, sheet_with_power_symbols("flags", &[])).unwrap();

    let mut reported = Vec::new();
    for (power_net, x) in [
        ("PWR_FLAG", 25.4),
        ("GND", 38.1),
        ("PWR_FLAG", 50.8),
        ("PWR_FLAG", 63.5),
        ("GND", 76.2),
    ] {
        let placed = add_power(&path, power_net, x).await;
        reported.push(placed["reference"].as_str().unwrap().to_string());
    }
    assert_eq!(reported, ["#FLG01", "#PWR01", "#FLG02", "#FLG03", "#PWR02"]);
    let placed = |lib_id: &str, designator: &str| {
        (
            lib_id.to_string(),
            designator.to_string(),
            vec![designator.to_string()],
        )
    };
    assert_eq!(
        crate::tools::placed_references(&path),
        vec![
            placed("power:GND", "#PWR01"),
            placed("power:GND", "#PWR02"),
            placed("power:PWR_FLAG", "#FLG01"),
            placed("power:PWR_FLAG", "#FLG02"),
            placed("power:PWR_FLAG", "#FLG03"),
        ]
    );
}

/// The nested project as KiCad saved it, laid out beside the stock
/// `sym-lib-table`.
fn nested_project_with_stock_libraries(dir: &std::path::Path) {
    for (name, content) in [
        ("nested_pages.kicad_pro", NESTED_PRO),
        ("nested_pages.kicad_sch", NESTED_ROOT),
        ("bank.kicad_sch", NESTED_BANK),
        ("cell.kicad_sch", NESTED_CELL),
    ] {
        std::fs::write(dir.join(name), content).unwrap();
    }
}

/// No sheet of the nested project holds a `#FLG`, so its `#PWR01`..
/// `#PWR016` do not push a flag to 17. A flag on `bank.kicad_sch` takes
/// `#FLG01` under `south` (page 2) and `#FLG02` under `north` (page 10);
/// one on `cell.kicad_sch` then reads those from the other file and
/// takes `#FLG03`..`#FLG06` in page order.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn pwr_flag_is_numbered_across_the_hierarchy_apart_from_pwr() {
    let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
    nested_project_with_stock_libraries(dir.path());
    let handler = handler().await;
    let flag = json!({"power_net": "PWR_FLAG", "x": 25.4, "y": 25.4});

    let bank = dir.path().join("bank.kicad_sch");
    let placed = serve(&handler, "add_power_symbol", &bank, flag.clone()).await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    assert_eq!(placed["reference"], json!("#FLG01"), "{placed}");
    let (property, records) = property_and_records(&bank, placed["uuid"].as_str().unwrap());
    assert_eq!(
        records,
        [
            (
                "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548"
                    .to_string(),
                "#FLG02".to_string()
            ),
            (
                "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff"
                    .to_string(),
                "#FLG01".to_string()
            ),
        ]
    );
    assert_eq!(property, "#FLG01");

    let cell = dir.path().join("cell.kicad_sch");
    let placed = serve(&handler, "add_power_symbol", &cell, flag).await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    let (property, records) = property_and_records(&cell, placed["uuid"].as_str().unwrap());
    assert_eq!(records, cell_records("#FLG", 3));
    assert_eq!(property, "#FLG03");
    assert_eq!(placed["other_sheets_unreadable"], json!([]), "{placed}");
}

/// `batch_add_power_symbol` numbers its flags in the same series: the
/// first takes `#FLG01`..`#FLG04`, the second `#FLG05`..`#FLG08`.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_batch_of_pwr_flags_is_numbered_in_the_flg_series() {
    let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
    nested_project_with_stock_libraries(dir.path());
    let cell = dir.path().join("cell.kicad_sch");
    let body = serve(
        &handler().await,
        "batch_add_power_symbol",
        &cell,
        json!({
            "power_net": "PWR_FLAG",
            "max_gap": 10,
            "pins": [
                {"reference": "R6", "pin_number": "1"},
                {"reference": "R7", "pin_number": "1"},
            ],
        }),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    let groups = body["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{body}");
    for (group, first) in groups.iter().zip([1, 5]) {
        let uuid = group["symbol"]["uuid"].as_str().unwrap();
        let (property, records) = property_and_records(&cell, uuid);
        assert_eq!(records, cell_records("#FLG", first), "{body}");
        assert_eq!(property, format!("#FLG0{first}"));
    }
}

#[tokio::test]
async fn power_and_label_writers_report_newly_merged_nets_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("short.kicad_sch");
    // Two separate vertical wires and an embedded power:GND symbol so the test
    // needs no external KiCad library install.
    std::fs::write(
        &path,
        "(kicad_sch\n\
           (version 20250610)\n\
           (generator \"copperpour\")\n\
           (uuid \"11111111-2222-3333-4444-555555555555\")\n\
           (paper \"A4\")\n\
           (lib_symbols\n\
             (symbol \"power:GND\"\n\
               (power)\n\
               (property \"Reference\" \"#PWR\" (at 0 -6.35 0) (hide yes))\n\
               (property \"Value\" \"GND\" (at 0 -3.81 0))\n\
               (symbol \"GND_0_1\"\n\
                 (pin power_in line (at 0 0 90) (length 0)\n\
                   (name \"~\" (effects (font (size 1.27 1.27))))\n\
                   (number \"1\" (effects (font (size 1.27 1.27))))\n\
                 )\n\
               )\n\
             )\n\
            (symbol \"Device:R\"\n\
              (in_bom yes) (on_board yes)\n\
              (property \"Reference\" \"R\" (at 2.032 0 90))\n\
              (property \"Value\" \"R\" (at 0 0 90))\n\
              (symbol \"R_0_1\"\n\
                (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none)))\n\
           )\n\
              (symbol \"R_1_1\"\n\
                (pin passive line (at 0 3.81 270) (length 1.27) (name \"~\" (effects (font (size 1.27 1.27)))) (number \"1\" (effects (font (size 1.27 1.27)))))\n\
                (pin passive line (at 0 -3.81 90) (length 1.27) (name \"~\" (effects (font (size 1.27 1.27)))) (number \"2\" (effects (font (size 1.27 1.27)))))\n\
              )\n\
            )\n\
           )\n\
           (symbol (lib_id \"Device:R\") (at 97.79 50.8 90) (unit 1) (in_bom yes) (on_board yes)\n\
            (uuid \"bbbbbbbb-0000-0000-0000-000000000001\")\n\
            (property \"Reference\" \"R1\" (at 97.79 48.26 0) (effects (font (size 1.27 1.27))))\n\
            (property \"Value\" \"10k\" (at 97.79 53.34 0) (effects (font (size 1.27 1.27))))\n\
            (pin \"1\" (uuid \"bbbbbbbb-0000-0000-0000-000000000002\"))\n\
            (pin \"2\" (uuid \"bbbbbbbb-0000-0000-0000-000000000003\"))\n\
            (instances (project \"short\" (path \"/11111111-2222-3333-4444-555555555555\" (reference \"R1\") (unit 1))))\n\
           )\n\
           (wire (pts (xy 50.8 50.8) (xy 50.8 76.2)) (stroke (width 0) (type default)) (uuid \"aaaaaaaa-0000-0000-0000-000000000001\"))\n\
           (wire (pts (xy 101.6 50.8) (xy 101.6 76.2)) (stroke (width 0) (type default)) (uuid \"aaaaaaaa-0000-0000-0000-000000000002\"))\n\
           (wire (pts (xy 152.4 50.8) (xy 152.4 76.2)) (stroke (width 0) (type default)) (uuid \"aaaaaaaa-0000-0000-0000-000000000003\"))\n\
         )\n",
    )
    .unwrap();

    let h = handler().await;

    // 1. Clean power symbol on wire 3 produces no merged_nets key.
    let clean_pwr = serve(
        &h,
        "add_power_symbol",
        &path,
        json!({ "power_net": "GND", "x": 152.4, "y": 76.2 }),
    )
    .await;
    assert_eq!(clean_pwr["is_error"], json!(false), "{clean_pwr}");
    assert!(clean_pwr.get("merged_nets").is_none(), "{clean_pwr}");

    // 2. Batch labels SIG_A + SIG_B on wire 1 report the new pair.
    let batch_short = serve(
        &h,
        "batch_add_schematic_net_label",
        &path,
        json!({
            "labels": [
                { "net": "SIG_A", "x": 50.8, "y": 63.5 },
                { "net": "SIG_B", "x": 50.8, "y": 55.88 },
            ]
        }),
    )
    .await;
    assert_eq!(batch_short["is_error"], json!(false), "{batch_short}");
    assert_eq!(
        batch_short["merged_nets"],
        json!([["SIG_A", "SIG_B"]]),
        "{batch_short}"
    );

    // 3. Adding GND on wire 1 expands the shorted group and reports all three.
    let power_short = serve(
        &h,
        "add_power_symbol",
        &path,
        json!({ "power_net": "GND", "x": 50.8, "y": 76.2 }),
    )
    .await;
    assert_eq!(power_short["is_error"], json!(false), "{power_short}");
    assert_eq!(
        power_short["merged_nets"],
        json!([["GND", "SIG_A", "SIG_B"]]),
        "{power_short}"
    );

    // 4. Adding one label SIG_C on wire 2 stays silent despite the pre-existing short on wire 1.
    let clean_label = serve(
        &h,
        "add_schematic_net_label",
        &path,
        json!({ "net": "SIG_C", "x": 101.6, "y": 63.5 }),
    )
    .await;
    assert_eq!(clean_label["is_error"], json!(false), "{clean_label}");
    assert!(clean_label.get("merged_nets").is_none(), "{clean_label}");

    // 5. Adding SIG_D on wire 2 reports only the newly shorted pair.
    let label_short = serve(
        &h,
        "add_schematic_net_label",
        &path,
        json!({ "net": "SIG_D", "x": 101.6, "y": 55.88 }),
    )
    .await;
    assert_eq!(label_short["is_error"], json!(false), "{label_short}");
    assert_eq!(
        label_short["merged_nets"],
        json!([["SIG_C", "SIG_D"]]),
        "{label_short}"
    );

    // 6. batch_add_power_symbol tying R1 pin 2 (at 101.6, 50.8 on wire 2) to GND
    //    expands wire 2's shorted group and reports all three.
    let batch_pwr_short = serve(
        &h,
        "batch_add_power_symbol",
        &path,
        json!({
            "power_net": "GND",
            "pins": [{ "reference": "R1", "pin_number": "2" }],
        }),
    )
    .await;
    assert_eq!(
        batch_pwr_short["is_error"],
        json!(false),
        "{batch_pwr_short}"
    );
    assert_eq!(
        batch_pwr_short["merged_nets"],
        json!([["GND", "SIG_A", "SIG_B", "SIG_C", "SIG_D"]]),
        "{batch_pwr_short}"
    );
}

/// The new symbol gets body style 1, whatever style the reused one shows.
#[test]
fn a_power_symbol_is_reused_for_its_pin_role_in_the_first_body_style() {
    for (first, second, expected) in [
        ("power_in", "power_out", ("Test:RAIL", "existing_symbol")),
        ("power_out", "power_in", ("power:RAIL", "default")),
    ] {
        let style = |number, role| {
            format!(
                r#"(symbol "RAIL_1_{number}" (pin {role} line (at 0 0 90) (length 0) (name "") (number "1")))"#
            )
        };
        let sheet = format!(
            r##"(kicad_sch (lib_symbols (symbol "Test:RAIL" (power) {} {}))
                (symbol (lib_id "Test:RAIL") (at 0 0 0) (unit 1) (body_style 2)
                    (property "Reference" "#PWR01") (property "Value" "RAIL")))"##,
            style(1, first),
            style(2, second)
        );
        let (lib_id, source) = power_lib_id(None, &parse_sexp(&sheet).unwrap(), "RAIL");
        assert_eq!((lib_id.as_str(), source), expected);
    }
}
