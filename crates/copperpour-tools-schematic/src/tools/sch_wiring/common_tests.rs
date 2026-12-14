//! Pins for `sch_wiring/common.rs` (#1106): the `(lib_id ` check that
//! separates top-level symbol instances from lib_symbols definitions, and
//! the anchor `insert_before_close` derives from it. Expected offsets come
//! from the fixture text itself (the first `\n\t(symbol` line carrying a
//! `(lib_id ` child), never from the function under test. The corrupted
//! variants are derived from the KiCad-resaved `power_rows_kicad10`
//! fixture; see its README.

use copperpour_sexp::writer::find_balanced_block;

use super::common::{find_first_symbol_instance, insert_before_close};

const SHEET: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/power_rows_kicad10.kicad_sch");

/// The fixture's first symbol instance, found without the function under
/// test: instances are the only one-tab `(symbol` lines whose next line is
/// a `(lib_id ` child.
fn first_instance(sheet: &str) -> usize {
    let nl = sheet
        .find("\n\t(symbol\n\t\t(lib_id ")
        .expect("fixture has a symbol instance");
    nl + "\n\t".len()
}

/// A lib_symbols-like `(symbol ...)` definition pasted as a direct child of
/// `kicad_sch`, on its own line before the real instances: it starts with
/// `(symbol` but has no `(lib_id ` child, so it must not become the
/// insertion anchor. Returns the corrupted sheet, the pasted block's end,
/// and the real instance's offset in the corrupted text.
fn sheet_with_toplevel_lib_definition() -> (String, usize, usize) {
    let sheet = SHEET.to_string();
    let lib_pos = sheet
        .find("\t(lib_symbols")
        .expect("fixture has lib_symbols");
    let def_pos = lib_pos
        + sheet[lib_pos..]
            .find("\t\t(symbol ")
            .expect("fixture has a definition");
    let (_, def_end) = find_balanced_block(&sheet, def_pos).expect("definition block balances");
    // Re-indent to KiCad's direct-child shape (1/2/1): the block opens on a
    // one-tab line, its children sit two tabs in, its closing paren one.
    let pasted = sheet[def_pos..def_end]
        .trim_start()
        .replace("\n\t\t)", "\n\t)")
        .replace("\n\t\t\t", "\n\t\t");
    assert!(
        !pasted.contains("(lib_id "),
        "a definition carries no lib_id"
    );

    let instance = first_instance(&sheet);
    let line_start = sheet[..instance].rfind('\n').expect("instance line") + 1;
    let pasted_start = line_start + 1;
    let pasted_end = pasted_start + pasted.len();
    let corrupted = format!(
        "{}\t{}\n\t{}",
        &sheet[..line_start],
        pasted,
        &sheet[line_start + 1..]
    );
    let corrupted_instance = instance + pasted.len() + "\n\t".len();
    (corrupted, pasted_end, corrupted_instance)
}

#[test]
fn the_anchor_is_the_first_instance_not_a_toplevel_definition() {
    // On the plain fixture the anchor is its first instance, located
    // independently above.
    assert_eq!(
        find_first_symbol_instance(SHEET),
        Some(first_instance(SHEET))
    );

    let (corrupted, _pasted_end, instance) = sheet_with_toplevel_lib_definition();
    // The pasted definition sits before the real instance; the anchor must
    // still point at the instance, not at the definition.
    assert_eq!(
        find_first_symbol_instance(&corrupted),
        Some(instance),
        "the (lib_id check must skip the lib_symbols-like block"
    );
}

#[test]
fn insert_before_close_skips_a_top_level_symbol_without_lib_id() {
    let (corrupted, pasted_end, instance) = sheet_with_toplevel_lib_definition();
    let out = insert_before_close(&corrupted, "(label \"NET\" (at 10 10 0))");
    let label_pos = out.find("(label \"NET\"").expect("label was inserted");
    assert!(
        label_pos < instance,
        "the label lands before the first real instance, at {label_pos} < {instance}"
    );
    assert!(
        label_pos >= pasted_end,
        "the label does not land inside the pasted definition, at {label_pos} >= {pasted_end}"
    );
}

/// A `(text` child whose body quotes `(lib_id ` carries the substring but is
/// not a symbol instance, so the `(symbol` prefix must rule it out too.
#[test]
fn a_text_block_quoting_lib_id_is_not_an_instance() {
    let sheet = SHEET.to_string();
    let instance = first_instance(&sheet);
    let line_start = sheet[..instance].rfind('\n').expect("instance line") + 1;
    let text_child = "(text \"(lib_id \\\"U?\\\")\" (at 10 10 0))";
    let corrupted = format!(
        "{}\t{}\n\t{}",
        &sheet[..line_start],
        text_child,
        &sheet[line_start + 1..]
    );
    let corrupted_instance = instance + text_child.len() + "\n\t".len();
    assert_eq!(
        find_first_symbol_instance(&corrupted),
        Some(corrupted_instance),
        "a (text child quoting (lib_id must not become the anchor"
    );
}
