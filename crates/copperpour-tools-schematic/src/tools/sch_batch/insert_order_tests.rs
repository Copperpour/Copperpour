//! `add_schematic_text` was not the only handler splicing at the file's last
//! `)`. `batch_connect_to_net` and `connect_to_net` did the same, and a label
//! or wire written after the symbol instances breaks the file exactly as #156
//! described — KiCad reports only "Failed to load schematic", and because the
//! file no longer loads, `kicad-cli erc` leaves a stale report in place.

use crate::tools::sch_wiring::insert_before_close;

const SCH: &str = "(kicad_sch\n\t(lib_symbols\n\t\t(symbol \"Device:R\")\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(uuid \"u1\")\n\t)\n\t(sheet_instances\n\t\t(path \"/\" (page \"1\"))\n\t)\n)\n";

#[test]
fn labels_land_before_the_symbol_instances() {
    let out = insert_before_close(SCH, "\n  (label \"NET\" (at 10 10 0))");
    let label = out.find("(label \"NET\"").expect("label written");
    let inst = out.find("(symbol\n\t\t(lib_id").expect("instance present");
    assert!(
        label < inst,
        "a label after the instances makes the file unloadable:\n{out}"
    );
    assert!(
        !out.contains(")(symbol"),
        "elements must not be glued: {out}"
    );
    assert!(
        !out.lines()
            .any(|line| line.ends_with(' ') || line.ends_with('\t')),
        "insertion must consume the target line's indent: {out:?}"
    );
}

/// The old splice point, for contrast: the file's final `)` sits after
/// everything, so anything inserted there lands last.
#[test]
fn the_old_final_paren_splice_would_land_after_the_instances() {
    let close = SCH.rfind(')').unwrap();
    let inst = SCH.find("(symbol\n\t\t(lib_id").unwrap();
    assert!(
        close > inst,
        "this test is meaningless if the last paren precedes the instances"
    );
}
