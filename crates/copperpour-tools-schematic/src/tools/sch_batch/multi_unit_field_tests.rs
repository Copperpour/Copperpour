use super::set_property_value;
use crate::tools::find_all_symbol_instance_blocks;
use copperpour_sexp::writer::{apply_edits, SexpEdit};

/// A 3-unit part plus an unrelated single-unit part. Every unit repeats the
/// reference and carries its own copy of the shared fields, which is how
/// eeschema writes them.
const SCH: &str = r#"(kicad_sch
	(version 20241209)
	(lib_symbols
		(symbol "74xx:74HC14"
			(property "Reference" "U")
			(property "Footprint" "")
		)
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 100 0)
		(unit 1)
		(property "Reference" "U6" (at 100 100 0))
		(property "Value" "74HC14" (at 100 100 0))
		(property "Footprint" "" (at 100 100 0))
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 115.24 0)
		(unit 2)
		(property "Reference" "U6" (at 100 115.24 0))
		(property "Value" "74HC14" (at 100 115.24 0))
		(property "Footprint" "" (at 100 115.24 0))
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 130.48 0)
		(unit 7)
		(property "Reference" "U6" (at 100 130.48 0))
		(property "Value" "74HC14" (at 100 130.48 0))
		(property "Footprint" "" (at 100 130.48 0))
	)
	(symbol
		(lib_id "Device:R")
		(at 200 100 0)
		(unit 1)
		(property "Reference" "R1" (at 200 100 0))
		(property "Value" "10k" (at 200 100 0))
		(property "Footprint" "" (at 200 100 0))
	)
)
"#;

/// The regression: field lookup stopped at the first instance, so assigning
/// a footprint to a multi-unit part left units 2..n blank. KiCad then had
/// one part claiming two different footprints.
#[test]
fn field_edit_reaches_every_unit() {
    let (out, counts) =
        set_property_value(SCH, "U6", "Footprint", "Package_SO:SOIC-14", false).unwrap();
    assert_eq!(counts.updated, 3);
    assert_eq!(
        out.matches(r#"(property "Footprint" "Package_SO:SOIC-14""#)
            .count(),
        3
    );
    // The neighbouring single-unit part must be untouched.
    assert!(out.contains(r#"(property "Reference" "R1" (at 200 100 0))"#));
    assert_eq!(
        out.matches(r#"(property "Footprint" "" (at 200"#).count(),
        1
    );
}

#[test]
fn single_unit_part_still_edits_once() {
    let (out, counts) = set_property_value(SCH, "R1", "Value", "15k", false).unwrap();
    assert_eq!(counts.updated, 1);
    assert_eq!(out, SCH.replacen(r#""Value" "10k""#, r#""Value" "15k""#, 1));
}

/// Deleting one unit's block used to leave the other six behind as orphans
/// referencing a component the caller believes is gone.
#[test]
fn delete_removes_every_unit() {
    let blocks = find_symbol_blocks(SCH, "U6");
    assert_eq!(blocks.len(), 3, "expected one block per unit: {blocks:?}");

    let edits = blocks
        .iter()
        .map(|&(s, e)| SexpEdit::delete(s, e))
        .collect();
    let out = apply_edits(SCH.to_string(), edits);
    assert!(
        !out.contains(r#""Reference" "U6""#),
        "no U6 unit should survive:\n{out}"
    );
    assert!(out.contains(r#""Reference" "R1""#), "R1 must survive");
    // The lib_symbols definition is not an instance and must stay.
    assert!(out.contains(r#"(symbol "74xx:74HC14""#));
}

/// The blocks must not overlap, or apply_edits would splice the file wrong.
#[test]
fn unit_blocks_are_disjoint_and_ordered() {
    let blocks = find_symbol_blocks(SCH, "U6");
    for w in blocks.windows(2) {
        assert!(w[0].1 <= w[1].0, "blocks overlap: {:?} {:?}", w[0], w[1]);
    }
}

/// Find every `(symbol ...)` block for a reference designator, each with its
/// leading whitespace so deletion leaves clean formatting.
///
/// One entry per unit: deleting a multi-unit part means deleting all of them.
/// Returns `(block_start, block_end)` byte offsets in `content`.
#[cfg(test)]
fn find_symbol_blocks(content: &str, reference: &str) -> Vec<(usize, usize)> {
    find_all_symbol_instance_blocks(content, reference)
        .into_iter()
        .filter_map(|(sym_start, _)| {
            copperpour_sexp::writer::find_block_with_leading_whitespace(content, sym_start)
        })
        .collect()
}
