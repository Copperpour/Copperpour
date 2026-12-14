use crate::tools::sch_wiring::no_connect_carry::*;
use copperpour_sexp::{
    parser::parse_sexp,
    writer::{find_balanced_block, find_block_starts},
};

const CARRY: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/no_connect_carry_kicad10.kicad_sch"
);

/// The marker on `R2` pin 1, as KiCad wrote it into the fixture.
const R2_MARKER: &str = "1a251b9a-30be-43fa-bf5f-04706ed82788";

fn tree(content: &str) -> copperpour_sexp::SexpNode {
    parse_sexp(content).expect("the fixture parses")
}

/// The fixture with `reference`'s placed symbol block cut out, standing in
/// for a mutation that removes the pin a marker protects.
fn without_symbol(reference: &str) -> String {
    let blocks = crate::tools::find_all_symbol_instance_blocks(CARRY, reference);
    assert_eq!(blocks.len(), 1, "the fixture places {reference} once");
    let (start, end) = blocks[0];
    format!("{}{}", &CARRY[..start], &CARRY[end..])
}

fn with_only_marker(uuid: &str) -> String {
    let mut content = CARRY.to_owned();
    let mut ranges = find_block_starts(CARRY, "no_connect")
        .into_iter()
        .filter_map(|start| find_balanced_block(CARRY, start))
        .filter(|&(start, end)| !CARRY[start..end].contains(uuid))
        .collect::<Vec<_>>();
    ranges.sort_by_key(|&(start, _)| std::cmp::Reverse(start));
    for (start, end) in ranges {
        content.replace_range(start..end, "");
    }
    content
}

#[test]
fn a_sheet_no_placement_change_touched_carries_nothing() {
    let carries = plan_no_connect_carry(&tree(CARRY), &tree(CARRY)).expect("nothing refuses");
    assert!(carries.is_empty(), "{carries:?}");
}

#[test]
fn replacement_matches_a_moved_pin_by_uuid_unit_and_number() {
    let before = with_only_marker(R2_MARKER);
    let after = before.replacen("(at 0 3.81 270)", "(at -3.81 0 0)", 1);
    assert_ne!(after, before);

    let placement_error = plan_no_connect_carry(&tree(&before), &tree(&after))
        .expect_err("ordinary placement identity includes unchanged local geometry");
    let NoConnectCarryError::Unmappable { .. } = placement_error else {
        panic!("expected an unmappable placement refusal: {placement_error:?}");
    };

    let carries = plan_no_connect_carry_for_replacement(&tree(&before), &tree(&after))
        .expect("replacement preserves the one symbol/unit/pin-number identity");
    let carry = carries
        .iter()
        .find(|carry| carry.uuid == R2_MARKER)
        .expect("R2's marker follows pin 1");
    assert_eq!(carry.from, (158.75, 156.21));
    assert_eq!(carry.to, (154.94, 160.02));
}

#[test]
fn replacement_refuses_a_renumbered_protected_pin() {
    let before = with_only_marker(R2_MARKER);
    let after = before.replacen("(number \"1\"", "(number \"3\"", 1);
    assert_ne!(after, before);
    let error = plan_no_connect_carry_for_replacement(&tree(&before), &tree(&after))
        .expect_err("pin 1 has no one-to-one arrival after renumbering");
    let NoConnectCarryError::Unmappable { reason } = error else {
        panic!("expected an unmappable replacement refusal: {error:?}");
    };
    assert!(reason.contains(R2_MARKER), "{reason}");
    assert!(reason.contains("0 matching pins"), "{reason}");
}

#[test]
fn replacement_refuses_a_duplicated_protected_pin_number() {
    let before = with_only_marker(R2_MARKER);
    let (start, end) = find_block_starts(&before, "pin")
        .into_iter()
        .find_map(|start| find_balanced_block(&before, start))
        .expect("the fixture embeds a pin block");
    let duplicate = before[start..end].to_owned();
    let mut after = before.clone();
    after.insert_str(end, &duplicate);

    let error = plan_no_connect_carry_for_replacement(&tree(&before), &tree(&after))
        .expect_err("two arrivals for one protected pin are ambiguous");
    let NoConnectCarryError::Unmappable { reason } = error else {
        panic!("expected an unmappable replacement refusal: {error:?}");
    };
    assert!(reason.contains(R2_MARKER), "{reason}");
    assert!(reason.contains("2 matching pins"), "{reason}");
}

#[test]
fn a_marker_whose_pin_left_the_result_refuses_rather_than_orphaning_it() {
    let after = without_symbol("R2");
    let error = plan_no_connect_carry(&tree(CARRY), &tree(&after))
        .expect_err("R2 pin 1 is gone, so its marker cannot be followed");
    let NoConnectCarryError::Unmappable { reason } = error else {
        panic!("expected an unmappable refusal, got {error:?}");
    };
    assert!(reason.contains(R2_MARKER), "{reason}");
    assert!(reason.contains("0 matching pins"), "{reason}");
}

#[test]
fn unresolved_library_geometry_refuses_rather_than_reading_absence_as_no_pin() {
    // Cutting lib_symbols leaves every placed symbol without pin geometry,
    // which is stale state rather than evidence no pin is under a marker.
    let (start, end) = find_block_starts(CARRY, "lib_symbols")
        .first()
        .and_then(|&start| find_balanced_block(CARRY, start))
        .expect("the fixture carries lib_symbols");
    let stripped = format!("{}{}", &CARRY[..start], &CARRY[end..]);
    let error = plan_no_connect_carry(&tree(&stripped), &tree(&stripped))
        .expect_err("pins that do not resolve cannot answer for a marker");
    let NoConnectCarryError::Unmappable { reason } = error else {
        panic!("expected an unmappable refusal, got {error:?}");
    };
    assert!(
        reason.contains("unresolved library pin geometry"),
        "{reason}"
    );
}

#[test]
fn a_marker_with_no_uuid_refuses_rather_than_being_left_behind() {
    let anchor = format!("\t\t(uuid \"{R2_MARKER}\")\n");
    assert_eq!(CARRY.matches(anchor.as_str()).count(), 1);
    let anonymous = CARRY.replace(anchor.as_str(), "");
    let error = plan_no_connect_carry(&tree(&anonymous), &tree(&anonymous))
        .expect_err("a marker with no UUID cannot be identified to move");
    let NoConnectCarryError::Unmappable { reason } = error else {
        panic!("expected an unmappable refusal, got {error:?}");
    };
    assert!(reason.contains("has no UUID"), "{reason}");
}
