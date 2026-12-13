//! #202: `bulk_move` shifted only the symbol's own `(at …)`. Property `(at …)`
//! coordinates are absolute in `.kicad_sch`, so Reference and Value text
//! stayed at the old location while the symbol moved away. The typed path
//! (`move_schematic_component` → `Symbol::translate`) always translated the
//! properties too — this was the second, text-based implementation that never
//! got the fix.

use super::*;
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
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

/// One symbol with Reference and Value at eeschema-style offsets beside
/// it. Reference carries a rotation, which must survive the move.
const SCH: &str = "(kicad_sch\n\t(version 20250610)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Device:R\"\n\t\t\t(property \"Reference\" \"R\" (at 0 0 0))\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(at 101.6 101.6 0)\n\t\t(unit 1)\n\t\t(uuid \"sym-1\")\n\t\t(property \"Reference\" \"R1\"\n\t\t\t(at 105.232 100.33 90)\n\t\t\t(effects (font (size 1.27 1.27)))\n\t\t)\n\t\t(property \"Value\" \"10k\"\n\t\t\t(at 105.232 102.87 0)\n\t\t)\n\t\t(instances\n\t\t\t(project \"p\"\n\t\t\t\t(path \"/root\" (reference \"R1\") (unit 1))\n\t\t\t)\n\t\t)\n\t)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n";

/// The placed symbol's `(at …)` and each property's, read back from the
/// written file. Numeric, so a float-formatting change can't break the
/// test and a wrong coordinate can't hide behind one.
fn positions(sch: &str) -> (Vec<f64>, Vec<(String, Vec<f64>)>) {
    let tree = copperpour_sexp::parse_sexp(sch).expect("parses");
    let symbol = tree
        .children()
        .unwrap()
        .iter()
        .find(|n| n.head() == Some("symbol") && n.find("lib_id").is_some())
        .expect("placed symbol");
    let at_of = |n: &copperpour_sexp::SexpNode| -> Vec<f64> {
        let at = n.find("at").expect("(at …)");
        (1..at.children().unwrap().len())
            .filter_map(|i| at.get_f64(i))
            .collect()
    };
    let props = symbol
        .find_all("property")
        .into_iter()
        .map(|p| {
            (
                p.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                at_of(p),
            )
        })
        .collect();
    (at_of(symbol), props)
}

async fn bulk_move(dx: f64, dy: f64) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("move.kicad_sch");
    std::fs::write(&path, SCH).unwrap();
    let result = handle_bulk_move(
        &json!({ "schematic": path.to_str().unwrap(),
                     "references": ["R1"], "dx": dx, "dy": dy }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");
    std::fs::read_to_string(&path).unwrap()
}

/// #120 end to end: a dot the pin vacates is pruned, and the response says
/// so. #315's wire-carrying move is gated on exactly this judgement.
///
/// Fixture is eeschema's own output (`kicad-cli sch upgrade`), not a
/// hand-written sheet — R1's pin sits mid-span on a wire at
/// (120.65, 139.7) and earns the dot there. Moving R1 away must strand it.
#[tokio::test]
async fn bulk_move_prunes_the_junction_its_pin_vacates() {
    const SHEET: &str =
        include_str!("../../../../copperpour-core/tests/fixtures/junction_reconcile.kicad_sch");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j.kicad_sch");
    std::fs::write(&path, SHEET).unwrap();
    let dots = |p: &std::path::Path| -> usize {
        std::fs::read_to_string(p)
            .unwrap()
            .matches("(junction")
            .count()
    };
    assert_eq!(dots(&path), 3, "fixture starts with three dots");

    let result = handle_bulk_move(
        &json!({ "schematic": path.to_str().unwrap(),
                     "references": ["R1"], "dx": 0.0, "dy": -20.32 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        !after.contains("(at 120.65 139.7)"),
        "the dot R1's pin left must be pruned: {after}"
    );
    // The T and the bus tee are untouched — only R1's point was in scope.
    assert_eq!(dots(&path), 2, "exactly one dot removed");
    assert!(after.contains("(at 120.65 170.18)"), "the T survives");
    assert!(after.contains("(at 260.35 140)"), "the bus tee survives");

    let body = format!("{:?}", result.content);
    assert!(
        body.contains("junctions_pruned_count"),
        "the response must report what it did: {body}"
    );
}

/// Every property keeps its offset from the symbol — which is the same as
/// saying it moved by whatever the symbol actually moved.
async fn assert_fields_follow(dx: f64, dy: f64) {
    let (before_sym, before_props) = positions(SCH);
    let after_src = bulk_move(dx, dy).await;
    let (after_sym, after_props) = positions(&after_src);

    // The handler snaps to the 1.27 grid, so the effective delta is not
    // necessarily the requested one — the fields must follow the real one.
    let (mdx, mdy) = (after_sym[0] - before_sym[0], after_sym[1] - before_sym[1]);
    assert_eq!(before_props.len(), after_props.len());
    for ((name, before), (after_name, after)) in before_props.iter().zip(&after_props) {
        assert_eq!(name, after_name, "property order preserved");
        assert!(
            (after[0] - (before[0] + mdx)).abs() < 1e-6
                && (after[1] - (before[1] + mdy)).abs() < 1e-6,
            "'{name}' must move with the symbol (delta {mdx}, {mdy}): \
                 {before:?} -> {after:?}\n{after_src}"
        );
        // A property's own rotation is independent of a translation.
        assert_eq!(
            before.get(2),
            after.get(2),
            "'{name}' rotation must not change"
        );
    }
    assert!(copperpour_sexp::parse_sexp(&after_src).is_ok());
}

#[tokio::test]
async fn field_text_moves_with_the_symbol() {
    // On-grid delta: symbol lands exactly where asked.
    assert_fields_follow(12.7, 2.54).await;
}

#[tokio::test]
async fn fields_follow_the_snapped_delta_not_the_requested_one() {
    // Off-grid delta: the symbol snaps, so the fields must move by the
    // snapped amount or they drift relative to the part.
    assert_fields_follow(1.0, 0.0).await;
}

/// A negative move exercises the same path in the other direction.
#[tokio::test]
async fn field_text_follows_a_negative_move() {
    assert_fields_follow(-25.4, -12.7).await;
}
